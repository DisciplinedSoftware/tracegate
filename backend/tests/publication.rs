//! Publishing a project to the optional service, with the service in this process so that it can
//! be cut off, restarted, made to lose an answer or run out of room. The desktop goes on working
//! through all of it, and the service shows only complete revisions, in order.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use base64::Engine;
use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::publish::{secrets, send};
use tracegate_share::{Config, Share};
use tracegate_types::publication::canonical;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn fails(app: &App, op: &str, input: Value) -> String {
    match app.run(op, input.clone(), "cli") {
        Ok(v) => panic!("{op} {input} should have failed, gave {v}"),
        Err(e) => e.to_string(),
    }
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tg-pub-{name}-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// What the test makes the service do wrong.
#[derive(Default)]
struct Faults {
    /// Stop the service after this many object parts were received (0: never).
    cut_after_puts: AtomicUsize,
    puts: AtomicUsize,
    /// The objects parts were sent for (the last segment of each PUT), in order.
    put_objects: std::sync::Mutex<Vec<String>>,
    /// Commit the next revision, then answer as if it failed.
    lose_next_commit_ack: AtomicBool,
    cut: tokio::sync::Notify,
}

struct Service {
    base: String,
    port: u16,
    dir: PathBuf,
    share: Arc<Share>,
    faults: Arc<Faults>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Service {
    fn start(dir: &std::path::Path, port: u16, max_bytes: Option<u64>) -> Service {
        let share = Arc::new(
            Share::open(Config { data_dir: dir.to_path_buf(), max_bytes, viewer_dir: None, secure_cookies: false }).unwrap(),
        );
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind(("127.0.0.1", port))).unwrap();
        let port = listener.local_addr().unwrap().port();
        let faults = Arc::new(Faults::default());
        let f = faults.clone();
        let app = tracegate_share::router(share.clone()).layer(axum::middleware::from_fn(
            move |req: axum::extract::Request, next: axum::middleware::Next| {
                let f = f.clone();
                async move {
                    let put = req.method() == "PUT";
                    if put {
                        let object = req.uri().path().rsplit('/').next().unwrap_or("").to_string();
                        f.put_objects.lock().unwrap().push(object);
                    }
                    let commit = req.uri().path().ends_with("/commit");
                    let response = next.run(req).await;
                    if put {
                        let n = f.puts.fetch_add(1, Ordering::SeqCst) + 1;
                        let cut = f.cut_after_puts.load(Ordering::SeqCst);
                        if cut > 0 && n >= cut {
                            f.cut.notify_one();
                        }
                    }
                    if commit && f.lose_next_commit_ack.swap(false, Ordering::SeqCst) {
                        return axum::response::IntoResponse::into_response(axum::http::StatusCode::BAD_GATEWAY);
                    }
                    response
                }
            },
        ));
        let f = faults.clone();
        runtime.spawn(async move {
            axum::serve(listener, app).with_graceful_shutdown(async move { f.cut.notified().await }).await.unwrap();
        });
        Service { base: format!("http://127.0.0.1:{port}"), port, dir: dir.to_path_buf(), share, faults, runtime: Some(runtime) }
    }

    /// The service goes away, as when its machine is switched off.
    fn stop(&mut self) {
        self.faults.cut.notify_one();
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_timeout(std::time::Duration::from_secs(5));
        }
    }

    fn restart(&mut self, max_bytes: Option<u64>) {
        self.stop();
        *self = Service::start(&self.dir.clone(), self.port, max_bytes);
    }

    fn viewer(&self, link_address: &str) -> Viewer {
        let token = link_address.split_once('#').unwrap().1.to_string();
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let r = agent.post(format!("{}/api/view/session", self.base)).send_json(json!({ "token": token })).unwrap();
        assert_eq!(r.status(), 200);
        Viewer { agent, base: self.base.clone() }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Viewer {
    agent: ureq::Agent,
    base: String,
}

impl Viewer {
    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        let mut r = self.agent.get(format!("{}/api/view/projects/{path}", self.base)).call().unwrap();
        (r.status().as_u16(), r.body_mut().read_to_vec().unwrap())
    }
    fn json(&self, path: &str) -> Value {
        let (status, bytes) = self.get(path);
        assert_eq!(status, 200, "{path}: {}", String::from_utf8_lossy(&bytes));
        serde_json::from_slice(&bytes).unwrap()
    }
    /// The record `id` of a revision.
    fn record(&self, project: &str, revision: u64, id: &str) -> Value {
        let manifest = self.json(&format!("{project}/revisions/{revision}"));
        let entry = manifest["sections"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|v| v.as_array().unwrap())
            .find(|e| e["id"] == id)
            .unwrap()
            .clone();
        self.json(&format!("{project}/revisions/{revision}/records/{}", entry["sha256"].as_str().unwrap()))
    }
}

/// The journal heads the service kept for a project, as a viewer of it reads them.
fn viewer_heads(svc: &Service, link_address: &str, project: &str) -> Vec<tracegate::journal::Head> {
    let answer = svc.viewer(link_address).json(&format!("{project}/journal-heads"));
    tracegate::journal::parse_heads(&answer.to_string()).unwrap()
}

fn memory_secrets() {
    // One store for the whole test binary: it is global, and tests run side by side (each keeps its
    // credential under its own service's address).
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| secrets::use_store(Arc::new(secrets::MemoryStore::default())));
}

const PROCESS: &str = r#"
name: Publish me
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: build, kind: "bpmn:task", name: Build, run: { command: "touch SENTINEL" } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: build }
  - { from: build, to: end }
"#;

const STRICT: &str = r#"
name: Strict
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    run: { command: ./check, allow_failure: true, result: { version: 1, outcomes: { pass: { exit_codes: [0] } } } }
    data: { mandatory: { accept: [pass] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: end }
"#;

/// Without the durations of open intervals, which are measured as of when they are read.
fn as_of(value: Value) -> Value {
    match value {
        Value::Object(m) => {
            Value::Object(m.into_iter().filter(|(k, _)| k != "total_seconds").map(|(k, v)| (k, as_of(v))).collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(as_of).collect()),
        other => other,
    }
}

struct Desk {
    dir: PathBuf,
    app: Option<App>,
    project: String,
    process: String,
}

impl Desk {
    fn new(sentinel: &std::path::Path) -> Desk {
        let dir = temp("desk");
        let app = App::open(&dir).unwrap();
        let project = run(&app, "project_create", json!({ "name": "Shared work" }))["id"].as_str().unwrap().to_string();
        // Forward slashes: a Windows path's backslashes would be escapes in the YAML string.
        let source = PROCESS.replace("SENTINEL", &sentinel.display().to_string().replace('\\', "/"));
        let process =
            run(&app, "process_create", json!({ "source": source, "project_id": project }))["id"].as_str().unwrap().to_string();
        Desk { dir, app: Some(app), project, process }
    }
    fn app(&self) -> &App {
        self.app.as_ref().unwrap()
    }
    /// The desktop is closed and opened again.
    fn restart(&mut self) {
        self.app = None;
        self.app = Some(App::open(&self.dir).unwrap());
    }
    fn item(&self, name: &str) -> String {
        run(self.app(), "item_create", json!({ "process_id": self.process, "name": name }))["id"].as_str().unwrap().to_string()
    }
    fn document(&self, item: &str, name: &str, bytes: &[u8]) -> String {
        let d = run(
            self.app(),
            "document_add",
            json!({ "item_id": item, "name": name, "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes) }),
        );
        d["sha256"].as_str().unwrap().to_string()
    }
    fn status(&self) -> Value {
        run(self.app(), "share_status", json!({ "project_id": self.project }))
    }
    fn publish_now(&self) -> Value {
        run(self.app(), "share_publish_now", json!({ "project_id": self.project }))
    }
    fn step(&self, at: chrono::DateTime<chrono::Utc>) -> send::StepReport {
        send::step(self.app(), at)
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.app = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn later(minutes: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now() + chrono::Duration::minutes(minutes)
}

/// Text that the checks can read (binary files wait for a person's review).
fn content(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| if i % 80 == 79 { b'\n' } else { b'a' + ((seed as usize * 7 + i) % 26) as u8 }).collect()
}

fn setup(name: &str) -> (Service, Desk, String, PathBuf) {
    memory_secrets();
    send::set_chunk_size(16 * 1024);
    let sentinel = temp(name).join("ran");
    let svc = Service::start(&temp(&format!("{name}-svc")), 0, None);
    let (_, credential) = svc.share.add_publisher("this desktop").unwrap();
    let desk = Desk::new(&sentinel);
    (svc, desk, credential, sentinel)
}

#[test]
fn an_interrupted_upload_resumes_after_restarts_and_publishes_complete_revisions_in_order() {
    let (mut svc, mut desk, credential, sentinel) = setup("resume");
    // Private until a person turns sharing on.
    assert_eq!(desk.status()["shared"], false);
    assert!(fails(desk.app(), "share_publish_now", json!({ "project_id": desk.project })).contains("not shared"));
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let status = desk.status();
    assert_eq!(status["credential"]["present"], true);
    // The credential is nowhere in the workspace.
    let audit = run(desk.app(), "audit_list", json!({ "limit": 50 }));
    assert!(!audit.to_string().contains(&credential), "the audit log holds the credential");

    let first = desk.item("first");
    desk.document(&first, "a.bin", &content(1, 40_000));
    let q = desk.publish_now();
    assert_eq!(q["state"], "queued", "{q}");
    let r = desk.step(send::now());
    assert_eq!(r.committed, vec![(desk.project.clone(), 1)], "{:?}", r.problems);
    let link = run(desk.app(), "share_link_create", json!({ "project_id": desk.project, "label": "reviewers" }));
    let address = link["address"].as_str().unwrap().to_string();
    assert!(address.starts_with(&format!("{}/view#tgv_", svc.base)), "{address}");
    let viewer = svc.viewer(&address);
    assert_eq!(viewer.json(&desk.project)["head"], 1);

    // A strict process pins its items to the definitions they started on.
    let strict = run(desk.app(), "process_create", json!({ "project_id": desk.project, "source": STRICT }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let strict_item =
        run(desk.app(), "item_create", json!({ "process_id": strict, "name": "pinned" }))["id"].as_str().unwrap().to_string();

    // Revision 2 has three new files of several parts each. The service is cut off after a few parts.
    for (i, name) in ["b.bin", "c.bin", "d.bin"].iter().enumerate() {
        desk.document(&first, name, &content(10 + i as u8, 50_000));
    }
    assert_eq!(desk.publish_now()["revision"], 2);
    svc.faults.cut_after_puts.store(4, Ordering::SeqCst);
    let r = desk.step(send::now());
    assert!(r.committed.is_empty());
    let status = desk.status();
    assert_eq!(status["publications"][0]["state"], "sending");
    assert!(status["last_error"].as_str().unwrap().contains("cannot be reached"), "{}", status["last_error"]);
    svc.stop();

    // Work goes on, offline: a new item, another file, and Publish now again. The engine never waits.
    let second = desk.item("second");
    desk.document(&second, "e.bin", &content(30, 20_000));
    let started = std::time::Instant::now();
    let queued = desk.publish_now();
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(queued["revision"], 3);
    assert_eq!(queued["parent_revision"], 1, "revision 2 was never committed: 3 follows 1 and holds all of 2");
    let r = desk.step(send::now());
    assert!(r.committed.is_empty());

    // The desktop is restarted, then the service comes back.
    desk.restart();
    svc.restart(None);
    let viewer = svc.viewer(&address);
    // Until the new revision is committed, the viewer sees revision 1 only.
    assert_eq!(viewer.json(&desk.project)["head"], 1);
    assert_eq!(viewer.get(&format!("{}/revisions/2", desk.project)).0, 404);
    // Not yet due (backing off), then due.
    assert!(desk.step(send::now()).committed.is_empty());
    let r = desk.step(later(30));
    assert_eq!(r.committed, vec![(desk.project.clone(), 3)], "{:?}", r.problems);

    // In order, complete, no history twice.
    let project = viewer.json(&desk.project);
    assert_eq!(project["head"], 3);
    let revisions: Vec<(u64, Option<u64>)> = project["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["revision"].as_u64().unwrap(), r["parent"].as_u64()))
        .collect();
    assert_eq!(revisions, vec![(3, Some(1)), (1, None)]);
    let manifest = viewer.json(&format!("{}/revisions/3", desk.project));
    let ids: Vec<&str> = manifest["sections"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|v| v.as_array().unwrap())
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    let unique: std::collections::BTreeSet<&&str> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "an object listed twice");
    // What the viewer reads is what the desktop shows, history and pinned definitions included.
    let state = viewer.record(&desk.project, 3, &format!("item:{second}/state"));
    let local = run(desk.app(), "item_get", json!({ "item_id": second }));
    // Open intervals are measured as of the revision: they are the only thing that moves.
    assert_eq!(canonical(&as_of(state)), canonical(&as_of(local)));
    for id in [format!("item:{first}/history"), format!("process:{}", desk.process), "report:overview".to_string()] {
        assert!(ids.contains(&id.as_str()), "{id} is not published");
    }
    let pinned = run(desk.app(), "item_get", json!({ "item_id": strict_item }))["snapshot_id"].as_str().unwrap().to_string();
    assert!(ids.contains(&format!("snapshot:{pinned}").as_str()), "the definitions a strict item is pinned to are published");
    // Every file, whole.
    for (seed, len) in [(1u8, 40_000usize), (10, 50_000), (11, 50_000), (12, 50_000), (30, 20_000)] {
        let bytes = content(seed, len);
        let sha = tracegate_types::publication::sha256_hex(&bytes);
        let (status, got) = viewer.get(&format!("{}/revisions/3/blobs/{sha}", desk.project));
        assert_eq!(status, 200);
        assert_eq!(got, bytes);
    }
    let status = desk.status();
    assert_eq!(status["last_published"]["revision"], 3);
    assert_eq!(status["pending"], 0);
    assert!(status["last_success_at"].is_string());
    // The published definition holds a command, and nothing ran it.
    assert!(!sentinel.exists());
}

#[test]
fn a_lost_acknowledgment_and_a_conflicting_revision_are_settled_without_duplicates() {
    let (svc, desk, credential, _) = setup("ack");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let item = desk.item("one");
    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);

    // Revision 2 is committed, but the answer is lost.
    desk.document(&item, "x.bin", &content(5, 1000));
    desk.publish_now();
    svc.faults.lose_next_commit_ack.store(true, Ordering::SeqCst);
    assert!(desk.step(send::now()).committed.is_empty());
    assert_eq!(svc.share_head(&desk.project), Some(2), "the service shows it");
    // A newer revision does not replace one whose commit was asked for: it follows it.
    desk.document(&item, "y.bin", &content(6, 1000));
    let third = desk.publish_now();
    assert_eq!(third["parent_revision"], 2);
    let r = desk.step(later(30));
    assert_eq!(r.committed, vec![(desk.project.clone(), 2), (desk.project.clone(), 3)], "{:?}", r.problems);
    let publications = desk.status()["publications"].clone();
    assert_eq!(publications[1]["receipt"]["revision"], 2, "the same receipt, once");

    // Another installation publishes revision 4 of this project meanwhile.
    let other = tracegate_types::publication::Manifest {
        format: tracegate_types::publication::FORMAT.into(),
        manifest_version: tracegate_types::publication::MANIFEST_VERSION,
        schema_version: tracegate_types::SCHEMA_VERSION,
        publisher_id: desk.status()["publisher_id"].as_str().unwrap().into(),
        project_id: desk.project.clone(),
        revision: 4,
        parent_revision: Some(3),
        created_at: "2026-12-19T00:00:00.000Z".into(),
        sections: Default::default(),
        journal_head: None,
    };
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let base = format!("{}/api/publish/projects/{}", svc.base, desk.project);
    agent
        .post(format!("{base}/revisions"))
        .header("Authorization", &format!("Bearer {credential}"))
        .send(other.to_canonical())
        .unwrap();
    assert_eq!(
        agent
            .post(format!("{base}/revisions/4/commit"))
            .header("Authorization", &format!("Bearer {credential}"))
            .send_empty()
            .unwrap()
            .status(),
        200
    );

    // This desktop's next revision is refused, and nothing of it is shown.
    desk.item("two");
    assert_eq!(desk.publish_now()["revision"], 4);
    assert!(desk.step(send::now()).committed.is_empty());
    let status = desk.status();
    assert_eq!(status["publications"][0]["state"], "conflict");
    assert!(status["publications"][0]["last_error"].as_str().unwrap().contains("Repair"), "{}", status["publications"][0]);
    assert_eq!(svc.share_head(&desk.project), Some(4));
    // Repaired: a new revision follows what the service shows.
    let repaired = run(desk.app(), "share_repair", json!({ "project_id": desk.project }));
    assert_eq!(repaired["queued"]["revision"], 5);
    assert_eq!(repaired["queued"]["parent_revision"], 4);
    assert_eq!(desk.step(send::now()).committed, vec![(desk.project.clone(), 5)]);
}

impl Service {
    fn share_head(&self, project: &str) -> Option<u64> {
        tracegate_share::list_projects(&self.share)
            .unwrap()
            .into_iter()
            .find(|p| p["id"] == project)
            .and_then(|p| p["head"].as_u64())
    }
}

#[test]
fn a_bypass_reason_is_published_with_its_run_and_a_secret_in_it_is_found_first() {
    let (_svc, desk, credential, _) = setup("bypass");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": _svc.base, "credential": credential }));
    let source = r#"
name: Signed
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: sign, kind: "bpmn:task", name: Sign off, data: { mandatory: { accept: [done] }, external: { type: sign, result: { version: 1, outcomes: { done: {} } } } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: sign }
  - { from: sign, to: end }
"#;
    let p = run(desk.app(), "process_create", json!({ "project_id": desk.project, "source": source }));
    let item =
        run(desk.app(), "item_create", json!({ "process_id": p["id"], "name": "signed" }))["id"].as_str().unwrap().to_string();
    run(desk.app(), "state_close", json!({ "item_id": item, "node_id": "sign" }));
    run(desk.app(), "bypass_configure", json!({ "project_id": desk.project, "bypass": "allowed", "actor": "ann" }));
    run(
        desk.app(),
        "bypass_request",
        json!({ "item_id": item, "node_id": "sign", "reason": "signed on paper, see AKIAABCDEFGHIJKLMNOP", "actor": "ann" }),
    );
    let preview = run(desk.app(), "share_preview", json!({ "project_id": desk.project }));
    assert_eq!(preview["blocked"], true, "{preview}");
    let findings = preview["findings"].to_string();
    assert!(findings.contains("AWS access key") && findings.contains(&format!("item:{item}/gates")), "{findings}");
    assert!(!findings.contains("AKIAABCDEFGHIJKLMNOP"), "a finding never repeats the secret");
}

#[test]
fn an_unsafe_or_incomplete_revision_is_never_shown() {
    let (mut svc, desk, credential, _) = setup("unsafe");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let item = desk.item("one");
    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);

    // Something that looks like a password: blocked here, and the service keeps revision 1.
    run(desk.app(), "item_update", json!({ "item_id": item, "variables": { "db": { "password": "hunter2hunter2" } } }));
    let blocked = desk.publish_now();
    assert_eq!(blocked["state"], "blocked", "{blocked}");
    assert!(blocked["findings"].to_string().contains("secret value"), "{blocked}");
    assert!(!blocked["findings"].to_string().contains("hunter2hunter2"), "a finding never repeats the secret");
    desk.step(later(30));
    assert_eq!(svc.share_head(&desk.project), Some(1));
    // Corrected (a reference instead of the value), it goes.
    run(desk.app(), "item_update", json!({ "item_id": item, "variables": { "db": { "password": "${DB_PASSWORD}" } } }));
    let fixed = desk.publish_now();
    assert_eq!(fixed["state"], "queued", "{fixed}");
    assert_eq!(desk.step(later(60)).committed.len(), 1);
    // The blocked revision took number 2: numbers only grow, gaps and all.
    assert_eq!(svc.share_head(&desk.project), Some(3));

    // A credential in evidence; and a file that cannot be read as text: a person decides.
    let leaked = desk.document(&item, "notes.txt", b"deploy with AKIAABCDEFGHIJKLMNOP please");
    let opaque = desk.document(&item, "image.bin", &[0u8, 159, 146, 150, 0, 1, 2, 3, 255, 254, 0, 0, 0, 7]);
    let preview = run(desk.app(), "share_preview", json!({ "project_id": desk.project }));
    assert_eq!(preview["blocked"], true);
    assert!(preview["findings"].to_string().contains("AWS access key"));
    assert_eq!(preview["review"][0]["sha256"], opaque.as_str());
    assert_eq!(desk.publish_now()["state"], "blocked");
    run(
        desk.app(),
        "share_review",
        json!({ "project_id": desk.project, "subject": format!("blob:{opaque}"), "decision": "publish", "reason": "a test image" }),
    );
    run(
        desk.app(),
        "share_review",
        json!({ "project_id": desk.project, "subject": format!("blob:{leaked}"), "decision": "withhold", "reason": "holds a key" }),
    );
    assert!(
        fails(
            desk.app(),
            "share_review",
            json!({ "project_id": desk.project, "subject": format!("blob:{leaked}"), "decision": "publish", "reason": " " })
        )
        .contains("reason")
    );
    let ok = desk.publish_now();
    assert_eq!(ok["state"], "queued", "{ok}");
    assert_eq!(desk.step(later(90)).committed.len(), 1);
    let note_ids = svc.manifest_ids(&desk.project, 5);
    assert!(note_ids.contains(&format!("blob:{opaque}")));
    assert!(!note_ids.contains(&format!("blob:{leaked}")), "withheld evidence is not sent");

    // Not enough room on the service: refused before anything is sent, retried later.
    svc.restart(Some(1));
    desk.document(&item, "big.bin", &content(40, 30_000));
    desk.publish_now();
    assert!(desk.step(later(120)).committed.is_empty());
    assert!(desk.status()["last_error"].as_str().unwrap().contains("room"), "{}", desk.status()["last_error"]);
    assert_eq!(svc.share_head(&desk.project), Some(5));
    svc.restart(None);
    assert_eq!(desk.step(later(240)).committed.len(), 1);

    // Content whose bytes are gone from the store here: blocked, not sent without it.
    let gone = desk.document(&item, "gone.bin", &content(50, 5000));
    std::fs::remove_file(desk.app().blobs.path(&gone)).unwrap();
    let missing = desk.publish_now();
    assert_eq!(missing["state"], "blocked");
    assert!(missing["findings"].to_string().contains("missing content"), "{missing}");
}

impl Service {
    fn manifest_ids(&self, project: &str, revision: u64) -> Vec<String> {
        // Read the stored manifest straight from the service's files, as its operator could.
        let conn = rusqlite::Connection::open(self.dir.join("share.db")).unwrap();
        let text: String = conn
            .query_row(
                "SELECT manifest FROM revisions WHERE project_id = ?1 AND revision = ?2",
                rusqlite::params![project, revision as i64],
                |r| r.get(0),
            )
            .unwrap();
        let m: tracegate_types::publication::Manifest = serde_json::from_str(&text).unwrap();
        m.entries().map(|e| e.id.clone()).collect()
    }
}

#[test]
fn revocation_and_withdrawal_wait_for_the_service_and_pausing_stops_sending() {
    let (mut svc, desk, credential, _) = setup("revoke");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    desk.item("one");
    desk.publish_now();
    desk.step(send::now());
    let link = run(desk.app(), "share_link_create", json!({ "project_id": desk.project }));
    let link_id = link["id"].as_str().unwrap().to_string();
    let address = link["address"].as_str().unwrap().to_string();
    let viewer = svc.viewer(&address);

    // Offline, a revocation is recorded and said to be pending: not claimed done.
    svc.stop();
    let revoked = run(desk.app(), "share_link_revoke", json!({ "project_id": desk.project, "link_id": link_id }));
    assert_eq!(revoked["state"], "pending");
    assert!(revoked["message"].as_str().unwrap().contains("not yet confirmed"));
    assert_eq!(desk.status()["requests"][0]["state"], "pending");
    svc.restart(None);
    // Until the desktop reaches the service, the link still works there: as said.
    let viewer2 = svc.viewer(&address);
    assert_eq!(viewer2.get(&desk.project).0, 200);
    desk.step(later(30));
    assert_eq!(desk.status()["requests"][0]["state"], "done");
    // An open session stops at once.
    assert_eq!(viewer2.get(&desk.project).0, 401);
    drop(viewer);

    // Paused: nothing is sent; what is queued stays queued.
    run(desk.app(), "share_pause", json!({ "project_id": desk.project, "paused": true }));
    desk.item("two");
    desk.publish_now();
    assert!(desk.step(later(60)).committed.is_empty());
    assert_eq!(desk.status()["pending"], 1);
    run(desk.app(), "share_pause", json!({ "project_id": desk.project, "paused": false }));
    assert_eq!(desk.step(later(61)).committed.len(), 1);

    // Stopping cancels what is queued and turns automatic sharing off.
    run(desk.app(), "share_auto", json!({ "project_id": desk.project, "enabled": true }));
    desk.item("three");
    let auto = desk.step(later(120));
    assert_eq!(auto.queued_by_auto, vec![desk.project.clone()]);
    assert_eq!(auto.committed.len(), 1, "queued by itself, then sent: {:?}", auto.problems);
    let nothing_new = desk.step(later(180));
    assert!(nothing_new.queued_by_auto.is_empty(), "no change, no revision");
    svc.stop();
    desk.item("four");
    desk.step(later(240));
    let stopped = run(desk.app(), "share_stop", json!({ "project_id": desk.project }));
    assert_eq!(stopped["cancelled"], 1);
    assert_eq!(desk.status()["auto"], false);
    svc.restart(None);
    assert!(desk.step(later(300)).committed.is_empty(), "a cancelled revision is not sent");

    // Withdrawn: the service shows nothing of the project any more.
    let link = run(desk.app(), "share_link_create", json!({ "project_id": desk.project }));
    let viewer = svc.viewer(link["address"].as_str().unwrap());
    let w = run(desk.app(), "share_withdraw", json!({ "project_id": desk.project }));
    assert_eq!(w["state"], "done");
    assert_eq!(viewer.get(&desk.project).0, 401);
    assert_eq!(svc.share_head(&desk.project), None);
    // The project stays fully usable here.
    let item = desk.item("after");
    assert_eq!(run(desk.app(), "item_get", json!({ "item_id": item }))["status"], "in_progress");
}

#[test]
fn sharing_is_decided_by_a_person_not_by_agents() {
    for name in [
        "share_configure",
        "share_publish_now",
        "share_auto",
        "share_link_create",
        "share_link_rotate",
        "share_link_revoke",
        "share_withdraw",
        "share_preview",
        "share_review",
    ] {
        assert!(tracegate::ops::find_public(name).is_some(), "{name} is a route of the desktop's interface");
        assert!(tracegate::ops::find_for_agents(name).is_none(), "{name} is offered to agents");
    }
    assert!(tracegate::ops::find_for_agents("share_status").is_some(), "status can be read");
    assert!(tracegate::ops::find_public("share_auto_queue").is_none());
    // Only https to another machine.
    assert!(tracegate::publish::check_service_url("http://example.org").is_err());
    assert!(tracegate::publish::check_service_url("http://127.0.0.1:9000").is_ok());
    assert!(tracegate::publish::check_service_url("https://share.example.org/").is_ok());
}

#[test]
fn a_viewer_reads_published_history_with_the_desktop_gone() {
    let (svc, desk, credential, _) = setup("gone");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let item = desk.item("kept");
    let sha = desk.document(&item, "report.txt", &content(3, 2_000));
    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);
    let link = run(desk.app(), "share_link_create", json!({ "project_id": desk.project, "label": "auditor" }));
    let project = desk.project.clone();
    let history_before = run(desk.app(), "item_history", json!({ "item_id": item }));
    let proof = run(desk.app(), "item_proof", json!({ "item_id": item }));

    // The owner's machine is off: the desktop is closed and its workspace is gone.
    drop(desk);

    // The proof kept from it is checked against what the service received: the revision carried
    // the end of the project's journal then, and the proof's chain goes through it.
    let heads = viewer_heads(&svc, link["address"].as_str().unwrap(), &project);
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].revision, Some(1));
    let checked = tracegate::journal::verify_bundle(&proof, &heads);
    assert!(checked.ok(), "{:#?}", checked.problems);
    // Cut before what was published, it no longer holds, even with its own head made to fit.
    let mut cut = proof.clone();
    let kept: Vec<Value> =
        proof["chain"].as_array().unwrap().iter().filter(|e| e["n"].as_u64() < Some(heads[0].n)).cloned().collect();
    cut["head"] = json!({ "n": kept.last().unwrap()["n"], "hash": kept.last().unwrap()["hash"] });
    cut["chain"] = Value::Array(kept);
    assert!(tracegate::journal::verify_bundle(&cut, &[]).ok());
    let problems = tracegate::journal::verify_bundle(&cut, &heads).problems;
    assert!(problems.iter().any(|p| p.contains("removed from its end") && p.contains("revision 1")), "{problems:#?}");

    let viewer = svc.viewer(link["address"].as_str().unwrap());
    let info = viewer.json(&project);
    assert_eq!(info["head"], 1);
    let history = viewer.record(&project, 1, &format!("item:{item}/history"));
    assert_eq!(history["trace"], format!("trace:{item}:top:0"));
    let trace = viewer.record(&project, 1, &format!("trace:{item}:top:0"));
    let ids =
        |visits: &Value| visits.as_array().unwrap().iter().map(|v| (v["id"].clone(), v["status"].clone())).collect::<Vec<_>>();
    assert_eq!(ids(&trace["visits"]), ids(&history_before["visits"]));
    // Its timeline: its states and what it waited for, as of the revision.
    let timeline = viewer.record(&project, 1, &format!("item:{item}/timeline"));
    assert_eq!(timeline["runs"][0]["item_id"], item.as_str());
    assert!(timeline["runs"][0]["steps"].as_array().is_some_and(|s| !s.is_empty()), "{timeline}");
    assert!(timeline.get("now").is_none(), "a revision says when it was taken; its records do not");
    let (status, bytes) = viewer.get(&format!("{project}/revisions/1/blobs/{sha}"));
    assert_eq!(status, 200);
    assert_eq!(bytes, content(3, 2_000));
}

#[test]
fn automatic_sharing_builds_nothing_while_nothing_changes() {
    let (svc, desk, credential, _) = setup("idle");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let item = desk.item("waiting");
    desk.document(&item, "notes.txt", &content(5, 3_000));
    run(desk.app(), "share_auto", json!({ "project_id": desk.project, "enabled": true }));
    let first = desk.step(later(1));
    assert_eq!(first.queued_by_auto, vec![desk.project.clone()]);
    assert_eq!(first.committed.len() + desk.step(later(2)).committed.len(), 1);
    let rows = |d: &Desk| d.status()["publications"].as_array().unwrap().len();
    let checked = |d: &Desk| -> Option<String> {
        d.app()
            .db
            .lock()
            .unwrap()
            .query_row("SELECT auto_checked_at FROM sharing WHERE project_id = ?1", [&d.project], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(rows(&desk), 1);

    // The item sits in an open state while time passes (its time there grows): no new revision,
    // and once the sender's own bookkeeping is seen, no revision is even built.
    desk.step(later(3));
    let built_at = checked(&desk);
    for minute in 4..10 {
        let r = desk.step(later(minute));
        assert!(r.queued_by_auto.is_empty(), "minute {minute}: {:?}", r);
    }
    assert_eq!(rows(&desk), 1, "an idle project publishes nothing new");
    assert_eq!(checked(&desk), built_at, "nothing changed, so nothing was built");

    // A change in another project makes it look again, and find nothing new for this one.
    run(desk.app(), "project_create", json!({ "name": "Elsewhere" }));
    assert!(desk.step(later(11)).queued_by_auto.is_empty());
    assert_ne!(checked(&desk), built_at, "a change in the store makes it look");
    assert_eq!(rows(&desk), 1);

    // A change in this project is published.
    run(desk.app(), "item_update", json!({ "item_id": item, "variables": { "progress": 2 } }));
    let changed = desk.step(later(12));
    assert_eq!(changed.queued_by_auto, vec![desk.project.clone()]);
    assert_eq!(changed.committed.len() + desk.step(later(13)).committed.len(), 1);
    assert_eq!(rows(&desk), 2);
}

#[test]
fn the_whole_audit_log_is_published_and_only_its_last_part_is_sent_again() {
    let (svc, desk, credential, _) = setup("audit");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let item = desk.item("busy");
    let quiet = desk.item("quiet");
    // Every change is an audit entry of the process: far more than the 1,000 once published.
    for n in 0..2_500 {
        run(desk.app(), "item_update", json!({ "item_id": item, "variables": { "n": n } }));
    }
    let total = |d: &Desk| run(d.app(), "audit_list", json!({ "process_id": d.process, "limit": 1 }))["total"].as_i64().unwrap();
    let before = total(&desk);
    assert!(before > 2_500, "{before}");
    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);
    let link = run(desk.app(), "share_link_create", json!({ "project_id": desk.project, "label": "auditor" }));
    let viewer = svc.viewer(link["address"].as_str().unwrap());
    let project = desk.project.clone();
    let index = viewer.record(&project, 1, &format!("process:{}/audit", desk.process));
    assert_eq!(index["total"], json!(before));
    let chunks: Vec<String> = index["chunks"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(chunks.len(), (before as usize).div_ceil(tracegate::publish::build::AUDIT_CHUNK));
    // Oldest first, every entry once, the same entries as the desktop's.
    let mut published = Vec::new();
    for id in &chunks {
        published.extend(viewer.record(&project, 1, id)["entries"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()));
    }
    let mut local = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let page = run(desk.app(), "audit_list", json!({ "process_id": desk.process, "limit": 1000, "before_id": cursor }));
        local.extend(page["entries"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()));
        cursor = page["next_before_id"].clone();
        if cursor.is_null() {
            break;
        }
    }
    local.reverse();
    assert_eq!(published, local);

    // One more change: the next revision differs from the first in its last audit record only,
    // and the full records before it are not sent again.
    let digest = |r: u64, id: &str| {
        let manifest = viewer.json(&format!("{project}/revisions/{r}"));
        manifest["sections"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|v| v.as_array().unwrap().clone())
            .find(|e| e["id"] == id)
            .map(|e| e["sha256"].as_str().unwrap().to_string())
    };
    let first: Vec<_> = chunks.iter().map(|c| digest(1, c).unwrap()).collect();
    svc.faults.put_objects.lock().unwrap().clear();
    run(desk.app(), "item_update", json!({ "item_id": item, "variables": { "n": "last" } }));
    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);
    let second: Vec<_> = chunks.iter().map(|c| digest(2, c).unwrap()).collect();
    let last = chunks.len() - 1;
    assert_eq!(first[..last], second[..last], "full audit records keep their digest");
    assert_ne!(first[last], second[last], "the last audit record holds the new entry");
    let sent = svc.faults.put_objects.lock().unwrap().clone();
    for old in &first[..last] {
        assert!(!sent.contains(old), "a full audit record was sent again");
    }
    assert!(sent.contains(&second[last]), "the changed audit record was sent");
    // A run that did not change publishes the same records: its gates and timeline say nothing of
    // when they were read.
    for record in [format!("item:{quiet}/gates"), format!("item:{quiet}/timeline")] {
        let (one, two) = (digest(1, &record), digest(2, &record));
        assert!(one.is_some(), "{record} is published");
        assert_eq!(one, two, "{record} keeps its digest");
        assert!(!sent.contains(&two.unwrap()), "{record} was sent again");
    }
}

#[test]
fn a_revision_shows_locks_and_attempts_by_step_and_bytes_only_under_the_limit() {
    let (svc, desk, credential, _) = setup("locks");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let source = "name: Edit\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\" }\n  - { id: work, kind: \"bpmn:task\", name: Edit it, run: { command: ./work, resources: [{ key: \"name:repo\", mode: write }] } }\n  - { id: end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: start, to: work }\n  - { from: work, to: end }\n";
    let p = run(desk.app(), "process_create", json!({ "source": source, "project_id": desk.project }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let item =
        |name: &str| run(desk.app(), "item_create", json!({ "process_id": p, "name": name }))["id"].as_str().unwrap().to_string();
    let (a, b) = (item("a"), item("b"));
    // a holds the lock while it runs; b waits for it.
    let job = run(desk.app(), "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(job["item"]["name"], "a");
    assert!(run(desk.app(), "job_claim", json!({ "worker": "w" }))["job"].is_null());
    // Bytes are published up to the project's limit; a larger file is listed, not sent, and does
    // not hold publication back.
    let small = desk.document(&a, "small.txt", &content(1, 2_000));
    let large = desk.document(&a, "large.txt", &content(2, 30_000));
    assert_eq!(desk.status()["max_file_bytes"], json!(tracegate::publish::build::DEFAULT_MAX_FILE_BYTES));
    fails(desk.app(), "share_file_limit", json!({ "project_id": desk.project, "max_bytes": 2u64 << 30 }));
    run(desk.app(), "share_file_limit", json!({ "project_id": desk.project, "max_bytes": 10_000 }));
    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);
    let link = run(desk.app(), "share_link_create", json!({ "project_id": desk.project, "label": "auditor" }));
    let viewer = svc.viewer(link["address"].as_str().unwrap());
    let project = desk.project.clone();

    let locks = viewer.record(&project, 1, &format!("item:{a}/locks"));
    assert_eq!(locks["holds"][0]["node_id"], "work", "{locks}");
    assert_eq!(locks["holds"][0]["key"], "name:repo");
    assert!(locks.get("capacity").is_none(), "the workspace's pools are not the project's: {locks}");
    let waits = viewer.record(&project, 1, &format!("item:{b}/locks"));
    assert_eq!(waits["waiting"][0]["node_id"], "work", "{waits}");
    assert!(
        waits["waiting"][0]["waits_for"][0].as_str().unwrap().contains("name:repo is held (write) by 'Edit it' of 'a'"),
        "{waits}"
    );
    let attempts = viewer.record(&project, 1, &format!("item:{a}/attempts"));
    let attempt = &attempts["attempts"][0];
    assert_eq!((attempt["node_id"].as_str(), attempt["status"].as_str()), (Some("work"), Some("running")), "{attempts}");
    assert!(attempt.get("token").is_none(), "the worker's lease token is never published: {attempt}");

    let note = viewer.record(&project, 1, "publication");
    assert_eq!(note["max_file_bytes"], 10_000);
    assert_eq!(note["too_large"][0]["sha256"], json!(large), "{note}");
    assert_eq!(viewer.get(&format!("{project}/revisions/1/blobs/{small}")).0, 200);
    assert_eq!(viewer.get(&format!("{project}/revisions/1/blobs/{large}")).0, 404);

    // a is done: its lock is history, and b holds it now.
    run(desk.app(), "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
    assert_eq!(run(desk.app(), "job_claim", json!({ "worker": "w" }))["job"]["item"]["name"], "b");
    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);
    let locks = viewer.record(&project, 2, &format!("item:{a}/locks"));
    assert_eq!(locks["holds"], json!([]));
    assert_eq!(
        (locks["released"][0]["node_id"].as_str(), locks["released"][0]["key"].as_str()),
        (Some("work"), Some("name:repo")),
        "{locks}"
    );
    assert_eq!(viewer.record(&project, 2, &format!("item:{b}/locks"))["holds"][0]["node_id"], "work");
}

#[test]
fn work_of_another_project_is_not_named_in_what_a_revision_says_about_locks() {
    let (svc, desk, credential, _) = setup("locks-other");
    run(desk.app(), "share_configure", json!({ "project_id": desk.project, "service_url": svc.base, "credential": credential }));
    let source = |name: &str| {
        format!(
            "name: {name}\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n  - {{ id: work, kind: \"bpmn:task\", name: {name} it, run: {{ command: ./work, resources: [{{ key: \"name:shared-bench\", mode: write }}] }} }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: work }}\n  - {{ from: work, to: end }}\n"
        )
    };
    // Another project of the same workspace holds the bench; the shared project's item waits.
    let other = run(desk.app(), "project_create", json!({ "name": "Confidential" }))["id"].as_str().unwrap().to_string();
    let secret = run(desk.app(), "process_create", json!({ "source": source("Tune"), "project_id": other }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    run(desk.app(), "item_create", json!({ "process_id": secret, "name": "prototype x" }));
    assert_eq!(run(desk.app(), "job_claim", json!({ "worker": "w" }))["job"]["item"]["name"], "prototype x");
    let mine = run(desk.app(), "process_create", json!({ "source": source("Test"), "project_id": desk.project }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let waiting =
        run(desk.app(), "item_create", json!({ "process_id": mine, "name": "mine" }))["id"].as_str().unwrap().to_string();
    // On the desktop, its owner sees who.
    let local = run(desk.app(), "resource_status", json!({ "item_id": waiting }));
    assert!(local["waiting"][0]["waits_for"][0].as_str().unwrap().contains("'Tune it' of 'prototype x'"), "{local}");

    desk.publish_now();
    assert_eq!(desk.step(send::now()).committed.len(), 1);
    let link = run(desk.app(), "share_link_create", json!({ "project_id": desk.project, "label": "auditor" }));
    let viewer = svc.viewer(link["address"].as_str().unwrap());
    let locks = viewer.record(&desk.project, 1, &format!("item:{waiting}/locks"));
    let why = locks["waiting"][0]["waits_for"][0].as_str().unwrap();
    assert_eq!(why, "name:shared-bench is held (write) by work of another project", "{locks}");
    let text = locks.to_string();
    assert!(!text.contains("prototype") && !text.contains("Tune") && !text.contains("Confidential"), "{text}");
}
