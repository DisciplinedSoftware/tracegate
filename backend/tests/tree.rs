//! The process tree of a command is stopped whole, and only it, whichever way the job ends early.
//!
//! The fixture is this test program itself, run again as a native executable from a directory whose
//! path has spaces: as `parent` it starts a `child`, which starts a `grandchild`, which writes a
//! marker after a delay (and, on Unix, ignores SIGTERM). A marker that appears means a process
//! outlived the stop.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::worker::{self, Client, WorkerOptions, tree::Tree};

/// How long the grandchild waits before writing its marker, unless TG_TREE_DELAY says otherwise.
const DELAY: Duration = Duration::from_secs(3);

/// The fixture's entry: a no-op when the test harness runs it, the fixture when it is run as one.
#[test]
fn fixture() {
    let Ok(role) = std::env::var("TG_TREE_FIXTURE") else { return };
    let dir = PathBuf::from(std::env::var("TG_TREE_DIR").unwrap());
    std::fs::write(dir.join(format!("{role}.pid")), std::process::id().to_string()).unwrap();
    if role == "holder" {
        // Plays a worker that holds a running command and is then killed outright.
        let command = std::env::var("TG_TREE_COMMAND").unwrap();
        let _tree = Tree::spawn(&command, |c| {
            c.env("TG_TREE_FIXTURE", "parent");
        })
        .unwrap();
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    }
    let next = match role.as_str() {
        "parent" => Some("child"),
        "child" => Some("grandchild"),
        _ => None,
    };
    match next {
        Some(next) => {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "fixture", "--nocapture", "--test-threads=1"])
                .env("TG_TREE_FIXTURE", next)
                .status()
                .unwrap();
            std::process::exit(status.code().unwrap_or(1));
        }
        None => {
            #[cfg(unix)]
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
            }
            let delay =
                std::env::var("TG_TREE_DELAY").ok().and_then(|d| d.parse().ok()).map(Duration::from_secs).unwrap_or(DELAY);
            std::thread::sleep(delay);
            std::fs::write(dir.join("marker"), "outlived").unwrap();
            std::process::exit(0);
        }
    }
}

struct Fixture {
    dir: PathBuf,
    exe: PathBuf,
    delay: Duration,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture::with_delay(DELAY)
    }
    /// A fixture whose grandchild waits `delay` before writing its marker.
    fn with_delay(delay: Duration) -> Fixture {
        let dir = std::env::temp_dir().join(format!("tracegate tree {}", uuid::Uuid::new_v4().simple())).join("with spaces");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(format!("tree fixture{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        Fixture { dir, exe, delay }
    }
    /// The command line that starts the fixture's parent.
    fn command(&self) -> String {
        format!("\"{}\" --exact fixture --nocapture --test-threads=1", self.exe.display())
    }
    fn env(&self, command: &mut std::process::Command) {
        command
            .env("TG_TREE_FIXTURE", "parent")
            .env("TG_TREE_DIR", &self.dir)
            .env("TG_TREE_DELAY", self.delay.as_secs().to_string());
    }
    fn wait_for_grandchild(&self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.dir.join("grandchild.pid").exists() {
            assert!(Instant::now() < deadline, "the fixture did not start its grandchild");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg_attr(windows, allow(dead_code))]
    fn pids(&self) -> Vec<u32> {
        ["parent", "child", "grandchild"]
            .iter()
            .filter_map(|r| std::fs::read_to_string(self.dir.join(format!("{r}.pid"))).ok())
            .filter_map(|p| p.trim().parse().ok())
            .collect()
    }
    /// After the grandchild's delay has passed: nothing of the tree is left, and it wrote nothing.
    fn assert_all_stopped(&self) {
        self.assert_all_stopped_within(Duration::from_secs(5));
    }
    /// The same, giving the tree `within` to be stopped.
    #[cfg_attr(windows, allow(unused_variables))]
    fn assert_all_stopped_within(&self, within: Duration) {
        #[cfg(unix)]
        {
            let deadline = Instant::now() + within;
            loop {
                let alive: Vec<u32> = self.pids().into_iter().filter(|p| alive(*p)).collect();
                if alive.is_empty() {
                    break;
                }
                assert!(Instant::now() < deadline, "still running: {alive:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        std::thread::sleep(self.delay + Duration::from_millis(500));
        assert!(!self.dir.join("marker").exists(), "a process of the tree outlived the stop");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.dir.parent().unwrap());
    }
}

/// Whether a process exists and is not a zombie waiting to be collected.
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    if unsafe { libc::kill(pid as i32, 0) } != 0 {
        return false;
    }
    // A zombie still answers kill(0); /proc says which it is on Linux, `ps` elsewhere (macOS).
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat.rsplit(')').next().unwrap_or_default().trim_start().starts_with('Z'),
        Err(_) if cfg!(target_os = "linux") => false,
        Err(_) => match std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output() {
            Ok(out) => {
                let stat = String::from_utf8_lossy(&out.stdout);
                !stat.trim().is_empty() && !stat.trim_start().starts_with('Z')
            }
            Err(_) => true,
        },
    }
}

#[test]
fn stopping_a_command_stops_its_children_and_grandchildren() {
    let f = Fixture::new();
    let mut tree = Tree::spawn(&f.command(), |c| f.env(c)).unwrap();
    f.wait_for_grandchild();
    let started = Instant::now();
    tree.stop();
    assert!(started.elapsed() < Duration::from_secs(5), "stopping took {:?}", started.elapsed());
    f.assert_all_stopped();
}

/// The shell ends first (it does on SIGTERM), its grandchild ignores SIGTERM: the group, still
/// held by the unreaped shell, is killed anyway.
#[cfg(unix)]
#[test]
fn descendants_of_a_shell_that_ended_first_are_stopped_too() {
    let f = Fixture::new();
    let mut tree = Tree::spawn(&format!("{} & wait", f.command()), |c| f.env(c)).unwrap();
    f.wait_for_grandchild();
    tree.stop();
    f.assert_all_stopped();
}

/// Only the command's own tree is signalled: a process next to it keeps running.
#[cfg(unix)]
#[test]
fn stopping_touches_nothing_outside_the_tree() {
    let mut bystander = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let f = Fixture::new();
    let mut tree = Tree::spawn(&f.command(), |c| f.env(c)).unwrap();
    f.wait_for_grandchild();
    tree.stop();
    assert!(bystander.try_wait().unwrap().is_none(), "a process outside the tree was stopped");
    bystander.kill().unwrap();
    let _ = bystander.wait();
    f.assert_all_stopped();
}

#[test]
fn a_command_that_ends_by_itself_reports_its_exit_code() {
    let mut tree = Tree::spawn("exit 3", |_| {}).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while tree.ended().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(worker::tree::exit_code(tree.finish().unwrap()), 3);
    // Quoting and the working directory are kept.
    let dir = std::env::temp_dir().join(format!("tracegate quoted {}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let command = if cfg!(windows) { "echo \"a  b\" > \"out file.txt\"" } else { "printf '%s' \"a  b\" > 'out file.txt'" };
    let mut tree = Tree::spawn(command, |c| {
        c.current_dir(&dir);
    })
    .unwrap();
    while tree.ended().unwrap().is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(worker::tree::exit_code(tree.finish().unwrap()), 0);
    let written = std::fs::read_to_string(dir.join("out file.txt")).unwrap();
    assert!(written.contains("a  b"), "{written:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn process_with(app: &App, f: &Fixture, timeout: &str) -> Value {
    let source = format!(
        "name: Tree\nnodes:\n  - {{ id: t, kind: \"bpmn:task\", name: T, run: {{ command: '{}', timeout: {timeout}, env: {{ TG_TREE_FIXTURE: parent, TG_TREE_DIR: \"${{dir}}\", TG_TREE_DELAY: \"{}\" }} }} }}\n",
        f.command().replace('\'', "''"),
        f.delay.as_secs()
    );
    app.run("process_create", json!({ "source": source }), "cli").unwrap()
}

fn start_worker(app: &Arc<App>, workdir: &Path, lease: f64) -> (Arc<AtomicBool>, Vec<std::thread::JoinHandle<()>>) {
    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        name: "tree".into(),
        pools: vec!["default".into()],
        workdir: workdir.to_path_buf(),
        poll: Duration::from_millis(20),
        lease_seconds: lease,
    };
    let threads = worker::spawn(Arc::new(Client::local(app.clone())), options, 1, stop.clone());
    (stop, threads)
}

fn job_status(app: &App) -> Value {
    app.run("job_list", json!({}), "cli").unwrap()["jobs"][0].clone()
}

#[test]
fn a_timeout_stops_the_whole_tree() {
    let f = Fixture::new();
    let app = Arc::new(App::temporary().unwrap());
    let p = process_with(&app, &f, "1s");
    app.run("item_create", json!({ "process_id": p["id"], "name": "i", "variables": { "dir": f.dir.to_string_lossy() } }), "cli")
        .unwrap();
    let (stop, threads) = start_worker(&app, &f.dir.join("work"), 30.0);
    let deadline = Instant::now() + Duration::from_secs(20);
    while job_status(&app)["status"] != "failed" {
        assert!(Instant::now() < deadline, "the job did not time out: {}", job_status(&app));
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(job_status(&app)["error"].as_str().unwrap().contains("time limit"));
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
    f.assert_all_stopped();
}

#[test]
fn a_cancelled_job_has_its_whole_tree_stopped() {
    let f = Fixture::new();
    let app = Arc::new(App::temporary().unwrap());
    // It holds a lock, which outlasts the cancellation until the worker has stopped the tree.
    let p = process_with(&app, &f, "1h, resources: [{ key: \"name:tree\" }]");
    app.run("item_create", json!({ "process_id": p["id"], "name": "i", "variables": { "dir": f.dir.to_string_lossy() } }), "cli")
        .unwrap();
    let (stop, threads) = start_worker(&app, &f.dir.join("work"), 3.0);
    f.wait_for_grandchild();
    let job = job_status(&app);
    app.run("job_cancel", json!({ "job_id": job["id"] }), "cli").unwrap();
    f.assert_all_stopped();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let held = app.run("resource_status", json!({}), "cli").unwrap()["holds"].clone();
        if held.as_array().unwrap().is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "the worker did not say it stopped the command: {held}");
        std::thread::sleep(Duration::from_millis(25));
    }
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn a_worker_shutting_down_stops_the_whole_tree() {
    let f = Fixture::new();
    let app = Arc::new(App::temporary().unwrap());
    let p = process_with(&app, &f, "1h");
    app.run("item_create", json!({ "process_id": p["id"], "name": "i", "variables": { "dir": f.dir.to_string_lossy() } }), "cli")
        .unwrap();
    let (stop, threads) = start_worker(&app, &f.dir.join("work"), 30.0);
    f.wait_for_grandchild();
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
    f.assert_all_stopped();
}

/// The server does not answer (here: its store is held by someone else). The time limit still stops
/// the command on time, and when heartbeats have not got through for longer than the lease, the
/// worker stops the command itself: the engine has taken the job back by then.
#[test]
fn a_server_that_does_not_answer_holds_up_neither_the_time_limit_nor_the_loss_of_the_lease() {
    // The time limit counts from the start of the command: it leaves the tree room to start (that
    // took more than 2s once on a macOS runner), and the grandchild waits longer than that.
    for (timeout, lease, delay, within) in [("8s", 60.0, 15, 20), ("1h", 2.0, 3, 5)] {
        let f = Fixture::with_delay(Duration::from_secs(delay));
        let app = Arc::new(App::temporary().unwrap());
        let p = process_with(&app, &f, timeout);
        app.run(
            "item_create",
            json!({ "process_id": p["id"], "name": "i", "variables": { "dir": f.dir.to_string_lossy() } }),
            "cli",
        )
        .unwrap();
        let (stop, threads) = start_worker(&app, &f.dir.join("work"), lease);
        f.wait_for_grandchild();
        {
            let _held = app.db.lock().unwrap();
            f.assert_all_stopped_within(Duration::from_secs(within));
        }
        stop.store(true, Ordering::Relaxed);
        for t in threads {
            t.join().unwrap();
        }
    }
}

/// Windows: a worker killed outright (TerminateProcess) lets go of its job object, which takes the
/// command's whole tree with it. (On Unix the command keeps running then: see the README.)
#[cfg(windows)]
#[test]
fn a_worker_killed_outright_takes_its_commands_tree_with_it_on_windows() {
    let f = Fixture::new();
    let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "fixture", "--nocapture", "--test-threads=1"])
        .env("TG_TREE_FIXTURE", "holder")
        .env("TG_TREE_DIR", &f.dir)
        .env("TG_TREE_COMMAND", f.command())
        .spawn()
        .unwrap();
    f.wait_for_grandchild();
    holder.kill().unwrap();
    let _ = holder.wait();
    f.assert_all_stopped();
}
