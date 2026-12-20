#!/usr/bin/env python3
"""The app, `tracegate-app`: its tray icon, menu, window and Quit, checked without a desktop.

Run on a session bus of its own, so that nothing shows up on a real panel, and on a display of its
own (Xvfb, or GTK's Broadway) for the window:

    xvfb-run -a dbus-run-session --config-file e2e/session-bus.conf -- \
        python3 e2e/tray.py backend/target/debug/tracegate-app

It plays the part of the panel (the StatusNotifierWatcher the icon registers with), starts the app
the way login does (`--hidden`), and then does what a person would: reads the icon and its menu,
chooses "Open in the browser", switches "Start at login" on and off, starts Tracegate a second
time (the running one shows its window), chooses "Open Tracegate", and chooses "Quit Tracegate…",
first saying no, then yes while a connection to the API is still open. A stand-in for xdg-open notes
what the browser was asked to open; login entries are written in a folder of the check's own.
All of it is done twice: with the panel there before the app, and with a panel that only comes up
after it, as happens to an app started at login.

The app needs a display: give it one of its own (never the one of a real desktop).
"""
import socket
import warnings
import os
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

import gi

warnings.simplefilter("ignore", DeprecationWarning)
gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

WATCHER = """
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
    <method name="RegisterStatusNotifierHost"><arg type="s" direction="in"/></method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
    <signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
    <signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
    <signal name="StatusNotifierHostRegistered"/>
  </interface>
</node>
"""

PORT = int(os.environ.get("E2E_TRAY_PORT", "8794"))
URL = f"http://127.0.0.1:{PORT}"
# The browser is sent to localhost, where passkeys work; programs keep the address they are given.
BROWSER = f"http://localhost:{PORT}"
registered = []  # (bus name, object path) of every icon that registered
came = threading.Event()


def on_call(connection, sender, path, interface, method, parameters, invocation):
    if method == "RegisterStatusNotifierItem":
        (service,) = parameters.unpack()
        # Either a bus name, or the path of the item on the caller's own connection.
        registered.append((sender, service) if service.startswith("/") else (service, "/StatusNotifierItem"))
        came.set()
    invocation.return_value(None)


def on_get(connection, sender, path, interface, name):
    return {
        "RegisteredStatusNotifierItems": GLib.Variant("as", [f"{n}{p}" for n, p in registered]),
        "IsStatusNotifierHostRegistered": GLib.Variant("b", True),
        "ProtocolVersion": GLib.Variant("i", 0),
    }[name]


def healthy():
    for _ in range(100):
        try:
            with urllib.request.urlopen(URL + "/api/health", timeout=5) as answer:
                return answer.status == 200
        except OSError:
            time.sleep(0.1)
    return False


def check(bus, binary, work, panel, end):
    """`end`: "quit" (Quit answered yes) or "sigterm" (stopped by the system while Quit's dialog is open)."""
    """`panel(True)` brings the panel up, `panel(False)` takes it away."""
    late = not registered and not came.is_set() and panel is not None
    opened = os.path.join(work, "opened.txt")
    answer = os.path.join(work, "answer.txt")
    config = os.path.join(work, "config")
    stand_in = os.path.join(work, "bin")
    os.mkdir(stand_in)
    with open(os.path.join(stand_in, "xdg-open"), "w") as f:
        f.write(f'#!/bin/sh\necho "$1" >> "{opened}"\n')
    os.chmod(os.path.join(stand_in, "xdg-open"), 0o755)
    env = dict(
        os.environ,
        PATH=stand_in + os.pathsep + os.environ["PATH"],
        HOME=os.path.join(work, "home"),
        XDG_CONFIG_HOME=config,
        TRACEGATE_APP_CONFIRM=answer,
    )
    data = os.path.join(work, "data")
    launch = [binary, "--data-dir", data, "--addr", f"127.0.0.1:{PORT}"]
    log_path = os.path.join(work, "app.stderr")
    log_file = open(log_path, "w")
    app = subprocess.Popen(launch + ["--hidden"], env=env, stderr=log_file, text=True)

    def log():
        return open(log_path).read()

    def logged(text, timeout=20):
        for _ in range(timeout * 10):
            if text in log():
                return True
            time.sleep(0.1)
        return False

    def asked(times):
        for _ in range(50):
            if os.path.exists(opened) and len(open(opened).read().split()) >= times:
                break
            time.sleep(0.1)
        found = open(opened).read().split() if os.path.exists(opened) else []
        links = [link for link in found if link.startswith(BROWSER + "/api/session/open?ticket=")]
        assert len(found) == times and links == found, f"the browser was asked for a sign-in link {times} time(s): {found}"
        assert len(set(found)) == times, "each sign-in link is a new one"

    try:
        assert healthy(), "the app serves the API"
        assert os.path.exists(os.path.join(data, "owner.json")), "it owns the workspace"
        if late:
            time.sleep(1)
            assert not registered, "no panel, no icon"
            panel(True)
        assert came.wait(20), "the icon registered with the panel"
        name, path = registered[0]

        def call(interface, method, args=None, reply=None, at=path):
            return bus.call_sync(name, at, interface, method, args, reply, Gio.DBusCallFlags.NONE, 5000, None).unpack()

        def prop(key):
            return call("org.freedesktop.DBus.Properties", "Get", GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", key)))[0]

        assert prop("Id") == "tracegate", prop("Id")
        assert prop("Title") == "Tracegate", prop("Title")
        assert prop("Category") == "ApplicationStatus", prop("Category")
        pixmaps = prop("IconPixmap")
        assert [(w, h) for w, h, _ in pixmaps] == [(22, 22), (32, 32), (48, 48), (64, 64)], [(w, h) for w, h, _ in pixmaps]
        assert all(len(data) == w * h * 4 for w, h, data in pixmaps)
        w, h, data_ = pixmaps[1]
        middle = (16 * w + 16) * 4
        assert list(data_[middle:middle + 4]) == [255, 29, 78, 216], "the icon is the blue mark"
        status = f"Running at {URL}"
        for _ in range(50):
            if prop("ToolTip")[2:] == ("Tracegate", status):
                break
            time.sleep(0.1)
        assert prop("ToolTip")[2:] == ("Tracegate", status), prop("ToolTip")
        menu = prop("Menu")

        def items():
            _, (_, _, children) = call("com.canonical.dbusmenu", "GetLayout", GLib.Variant("(iias)", (0, -1, [])), at=menu)
            return [(i, props.get("label", props.get("type")), props.get("enabled", True), props.get("toggle-state")) for i, props, _ in children]

        shown = [(label, enabled) for _, label, enabled, _ in items()]
        assert shown == [
            ("Open Tracegate", True), (status, False), ("Open in the browser", True), ("separator", True),
            ("Start at login", True), ("separator", True), ("Quit Tracegate…", True),
        ], shown

        def choose(label):
            item = next(i for i, text, _, _ in items() if text == label)
            call("com.canonical.dbusmenu", "Event", GLib.Variant("(isvu)", (item, "clicked", GLib.Variant("i", 0), 0)), at=menu)

        def at_login():
            return next(state for _, text, _, state in items() if text == "Start at login")

        time.sleep(0.5)
        assert not os.path.exists(opened), "hidden, it opens nothing"
        assert "the window is shown" not in log(), log()
        choose("Open in the browser")
        asked(1)

        # Start at login: an autostart entry of this user (here: of the check's own folder), and gone again.
        entry = os.path.join(config, "autostart", "tracegate.desktop")
        assert at_login() == 0
        choose("Start at login")
        for _ in range(50):
            if os.path.exists(entry) and at_login() == 1:
                break
            time.sleep(0.1)
        assert os.path.exists(entry) and at_login() == 1, "switched on"
        text = open(entry).read()
        exec_line = next(line for line in text.splitlines() if line.startswith("Exec="))
        program = f'"{binary}"' if " " in binary else binary  # quoted as desktop entries are
        assert exec_line.startswith(f"Exec={program} ") and exec_line.endswith(" --hidden") and data in exec_line, exec_line
        choose("Start at login")
        for _ in range(50):
            if not os.path.exists(entry) and at_login() == 0:
                break
            time.sleep(0.1)
        assert not os.path.exists(entry) and at_login() == 0, "switched off"

        # Started again: it is the running app that shows itself, in its own window.
        again = subprocess.run(launch, env=env, stderr=subprocess.PIPE, text=True, timeout=30)
        assert again.returncode == 0 and "already runs" in again.stderr, again.stderr
        assert logged("the window is shown"), log()
        assert logged(f"the window shows {BROWSER}/"), "signed in, it shows the UI: " + log()
        asked(1)  # the browser was not asked again
        choose("Open Tracegate")
        time.sleep(1)
        assert log().count("the window is shown") == 2, log()
        assert log().count(f"the window shows {BROWSER}/") == 1, "the window keeps its page: " + log()

        # Quit asks first: "no" leaves it running.
        with open(answer, "w") as f:
            f.write("no")
        choose("Quit Tracegate…")
        assert logged("quit asked and answered 'no'"), log()
        assert "No command runs now." in log(), log()
        assert app.poll() is None and healthy(), "it still runs"

        if end == "sigterm":
            # The real dialog, open, when the system stops Tracegate (logging out): it ends all
            # the same, without an answer, and lets the workspace go.
            with open(answer, "w") as f:
                f.write("ask")
            choose("Quit Tracegate…")
            time.sleep(2)
            assert app.poll() is None and healthy(), "the dialog waits for an answer: " + log()
            app.terminate()
            assert app.wait(30) == 0, "stopped while its dialog is open, it ends: " + log()
            assert not os.path.exists(os.path.join(data, "owner.json")), "the workspace is let go"
            assert "did not end within 10s" in log(), log()
            assert ("no tray icon for now" in log()) == late, log()
            return

        # Someone is still connected, in the middle of a request that never ends.
        hanging = socket.create_connection(("127.0.0.1", PORT))
        hanging.sendall(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        time.sleep(0.3)
        with open(answer, "w") as f:
            f.write("yes")
        call("org.kde.StatusNotifierItem", "Activate", GLib.Variant("(ii)", (0, 0)))  # a click on the icon: Open
        choose("Quit Tracegate…")
        assert app.wait(20) == 0, "Quit stops it, cleanly, whoever is still connected: " + log()
        hanging.close()
        assert not os.path.exists(os.path.join(data, "owner.json")), "the workspace is let go"
        assert "quit asked and answered 'yes'" in log() and "asked to stop" in log(), log()
        assert ("no tray icon for now" in log()) == late, log()
        assert os.path.exists(os.path.join(work, "tracegate-app.log")), "the log is kept beside the workspace"
    finally:
        if app.poll() is None:
            app.kill()
        log_file.close()


def main():
    binary = os.path.abspath(sys.argv[1])
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    info = Gio.DBusNodeInfo.new_for_xml(WATCHER).interfaces[0]
    bus.register_object("/StatusNotifierWatcher", info, on_call, on_get, None)
    loop = GLib.MainLoop()
    result = {}
    owned = []

    def panel(up):
        """Brings the panel up or takes it away, on the main loop, and waits until that is done."""
        done = threading.Event()

        def change():
            if up:
                owned.append(Gio.bus_own_name_on_connection(bus, "org.kde.StatusNotifierWatcher", Gio.BusNameOwnerFlags.NONE, None, None))
            else:
                Gio.bus_unown_name(owned.pop())
            done.set()
            return False

        GLib.idle_add(change)
        done.wait()

    def run():
        try:
            panel(True)
            with tempfile.TemporaryDirectory(prefix="tracegate-tray-") as work:
                check(bus, binary, work, None, "quit")
            panel(False)
            registered.clear()
            came.clear()
            with tempfile.TemporaryDirectory(prefix="tracegate-tray-") as work:
                check(bus, binary, work, panel, "sigterm")
            result["ok"] = (
                "tray: ok (the app started hidden; icon registered with a panel that was there and with one that came later, "
                "menu read, 'Open in the browser' gave a sign-in link of " + BROWSER + ", 'Start at login' wrote and removed "
                "the autostart entry, "
                "started twice it showed its own window signed in, 'Open Tracegate' showed it again, "
                "'Quit' answered no kept it, answered yes stopped it with a connection open; "
                "stopped by the system while Quit's dialog was open, it ended)"
            )
        except BaseException as e:  # reported below, on the main thread
            result["error"] = e
        loop.quit()

    threading.Thread(target=run, daemon=True).start()
    loop.run()
    if "error" in result:
        raise result["error"]
    print(result["ok"])


if __name__ == "__main__":
    if os.environ.get("DBUS_SESSION_BUS_ADDRESS", "").find("/run/user/") >= 0 and not os.environ.get("E2E_TRAY_ANY_BUS"):
        sys.exit("tray: run this under dbus-run-session, not on the bus of a real desktop")
    main()
