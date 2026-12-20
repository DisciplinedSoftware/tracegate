#!/usr/bin/env python3
"""The tray icon of `tracegate --tray`, checked without a desktop.

Run on a session bus of its own, so that nothing shows up on a real panel:

    dbus-run-session -- python3 e2e/tray.py backend/target/debug/tracegate

It plays the part of the panel (the StatusNotifierWatcher the icon registers with), starts
Tracegate the way its launcher does (`--tray`), and then does what a person would:
starts it a second time, reads the icon and its menu, chooses "Open Tracegate" and chooses "Quit"
while a connection to the server is still open. A stand-in for xdg-open notes what the browser was
asked to open: each time, a one-time sign-in link of the running desktop. All of it is done twice: with the panel there before the server, and with a panel
that only comes up after it, as happens to a server started at login.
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


def check(bus, binary, work, panel):
    """`panel(True)` brings the panel up, `panel(False)` takes it away."""
    late = not registered and not came.is_set() and panel is not None
    opened = os.path.join(work, "opened.txt")
    stand_in = os.path.join(work, "bin")
    os.mkdir(stand_in)
    with open(os.path.join(stand_in, "xdg-open"), "w") as f:
        f.write(f'#!/bin/sh\necho "$1" >> "{opened}"\n')
    os.chmod(os.path.join(stand_in, "xdg-open"), 0o755)
    env = dict(os.environ, PATH=stand_in + os.pathsep + os.environ["PATH"])
    launch = [binary, "--data-dir", os.path.join(work, "data"), "--addr", f"127.0.0.1:{PORT}", "--tray"]
    server = subprocess.Popen(launch, env=env, stderr=subprocess.PIPE, text=True)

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
        assert healthy(), "the server answers"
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
        w, h, data = pixmaps[1]
        middle = (16 * w + 16) * 4
        assert list(data[middle:middle + 4]) == [255, 29, 78, 216], "the icon is the blue mark"
        assert prop("ToolTip")[2:] == ("Tracegate", URL), prop("ToolTip")
        menu = prop("Menu")

        _, (_, _, children) = call("com.canonical.dbusmenu", "GetLayout", GLib.Variant("(iias)", (0, -1, [])), at=menu)
        items = [(i, props.get("label", props.get("type")), props.get("enabled", True)) for i, props, _ in children]
        assert [(label, enabled) for _, label, enabled in items] == [
            ("Open Tracegate", True), (URL, False), ("separator", True), ("Quit", True),
        ], items

        def choose(label):
            item = next(i for i, text, _ in items if text == label)
            call("com.canonical.dbusmenu", "Event", GLib.Variant("(isvu)", (item, "clicked", GLib.Variant("i", 0), 0)), at=menu)

        asked(1)  # --open, when it started
        # Started a second time: the one that runs is opened, and nothing else happens.
        again = subprocess.run(launch, env=env, stderr=subprocess.PIPE, text=True, timeout=20)
        assert again.returncode == 0 and "already runs" in again.stderr, again.stderr
        asked(2)
        assert len(registered) == 1, "there is still one icon"
        choose("Open Tracegate")
        asked(3)
        # A click on the icon itself opens it too.
        call("org.kde.StatusNotifierItem", "Activate", GLib.Variant("(ii)", (0, 0)))
        asked(4)

        # Someone is still connected, in the middle of a request that never ends.
        hanging = socket.create_connection(("127.0.0.1", PORT))
        hanging.sendall(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        time.sleep(0.3)
        choose("Quit")
        assert server.wait(15) == 0, "Quit stops the server, cleanly, whoever is still connected"
        hanging.close()
        log = server.stderr.read()
        assert "stopped from the tray" in log, log
        assert ("no tray icon for now" in log) == late, log
    finally:
        if server.poll() is None:
            server.kill()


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
                check(bus, binary, work, None)
            panel(False)
            registered.clear()
            came.clear()
            with tempfile.TemporaryDirectory(prefix="tracegate-tray-") as work:
                check(bus, binary, work, panel)
            result["ok"] = (
                "tray: ok (icon registered with a panel that was there and with one that came later, menu read, "
                f"started twice, 'Open Tracegate' gave the browser a sign-in link of {BROWSER}, 'Quit' stopped it with a connection open)"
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
