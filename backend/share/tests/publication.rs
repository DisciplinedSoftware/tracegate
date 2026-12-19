//! The publication service on its own, as publishers and viewers reach it over HTTP: revisions
//! are shown whole or not at all, and a link opens one project, until it is revoked.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tracegate_share::{Config, Share, router};
use tracegate_types::publication::{Entry, FORMAT, MANIFEST_VERSION, Manifest, canonical, sha256_hex};

struct Service {
    base: String,
    share: Arc<Share>,
    _runtime: tokio::runtime::Runtime,
    dir: std::path::PathBuf,
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn service(max_bytes: Option<u64>) -> Service {
    let dir = std::env::temp_dir().join(format!("tg-share-{}", uuid_like()));
    let share =
        Arc::new(Share::open(Config { data_dir: dir.clone(), max_bytes, viewer_dir: None, secure_cookies: false }).unwrap());
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = router(share.clone());
    runtime.spawn(async move { axum::serve(listener, app).await.unwrap() });
    Service { base, share, _runtime: runtime, dir }
}

/// A name no other test of this run has: tests start together, so a clock reading alone can repeat
/// (two services on one folder then lock each other out).
fn uuid_like() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{n}-{:?}", std::process::id(), std::time::Instant::now()).replace(|c: char| !c.is_ascii_alphanumeric(), "")
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).build().into()
}

/// A browser of one person: it keeps the cookies the service sets.
fn browser() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).build().into()
}

struct Answer {
    status: u16,
    body: Value,
    headers: BTreeMap<String, String>,
    bytes: Vec<u8>,
}

fn answer(mut r: ureq::http::Response<ureq::Body>) -> Answer {
    let status = r.status().as_u16();
    let headers = r.headers().iter().map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string())).collect();
    let bytes = r.body_mut().read_to_vec().unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Answer { status, body, headers, bytes }
}

fn get(agent: &ureq::Agent, url: &str, bearer: Option<&str>) -> Answer {
    let mut req = agent.get(url);
    if let Some(t) = bearer {
        req = req.header("Authorization", &format!("Bearer {t}"));
    }
    answer(req.call().unwrap())
}

fn send(agent: &ureq::Agent, method: &str, url: &str, bearer: Option<&str>, body: &[u8]) -> Answer {
    let mut req = ureq::http::Request::builder().method(method).uri(url);
    if let Some(t) = bearer {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    answer(agent.run(req.body(body.to_vec()).unwrap()).unwrap())
}

/// What a desktop would publish: some records and blobs of one project.
struct Revision {
    manifest: Manifest,
    objects: BTreeMap<String, Vec<u8>>,
}

fn revision(
    publisher: &str,
    project: &str,
    revision: u64,
    parent: Option<u64>,
    records: &[(&str, Value)],
    blobs: &[(&str, &[u8])],
) -> Revision {
    let mut sections: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    let mut objects = BTreeMap::new();
    for (id, value) in records {
        let bytes = canonical(value).into_bytes();
        let sha = sha256_hex(&bytes);
        sections.entry("states".into()).or_default().push(Entry {
            id: id.to_string(),
            kind: "record".into(),
            sha256: sha.clone(),
            size: bytes.len() as u64,
            name: String::new(),
        });
        objects.insert(sha, bytes);
    }
    for (name, bytes) in blobs {
        let sha = sha256_hex(bytes);
        sections.entry("evidence".into()).or_default().push(Entry {
            id: format!("blob:{sha}"),
            kind: "blob".into(),
            sha256: sha.clone(),
            size: bytes.len() as u64,
            name: name.to_string(),
        });
        objects.insert(sha, bytes.to_vec());
    }
    Revision {
        manifest: Manifest {
            format: FORMAT.into(),
            manifest_version: MANIFEST_VERSION,
            schema_version: tracegate_types::SCHEMA_VERSION,
            publisher_id: publisher.into(),
            project_id: project.into(),
            revision,
            parent_revision: parent,
            created_at: "2026-12-19T00:00:00.000Z".into(),
            sections,
            journal_head: Some(tracegate_types::publication::JournalHead { n: revision, hash: format!("{revision:064x}") }),
        },
        objects,
    }
}

fn stage(s: &Service, token: &str, r: &Revision) -> Answer {
    send(
        &agent(),
        "POST",
        &format!("{}/api/publish/projects/{}/revisions", s.base, r.manifest.project_id),
        Some(token),
        r.manifest.to_canonical().as_bytes(),
    )
}

fn put(s: &Service, token: &str, project: &str, sha: &str, offset: u64, bytes: &[u8]) -> Answer {
    send(&agent(), "PUT", &format!("{}/api/publish/projects/{project}/objects/{sha}?offset={offset}", s.base), Some(token), bytes)
}

fn commit(s: &Service, token: &str, r: &Revision) -> Answer {
    send(
        &agent(),
        "POST",
        &format!("{}/api/publish/projects/{}/revisions/{}/commit", s.base, r.manifest.project_id, r.manifest.revision),
        Some(token),
        b"",
    )
}

/// Stages, sends what is missing, commits.
fn publish(s: &Service, token: &str, r: &Revision) -> Answer {
    let staged = stage(s, token, r);
    assert_eq!(staged.status, 200, "{}", staged.body);
    for m in staged.body["missing"].as_array().unwrap() {
        let sha = m["sha256"].as_str().unwrap();
        let sent = put(s, token, &r.manifest.project_id, sha, 0, &r.objects[sha]);
        assert_eq!(sent.status, 200, "{}", sent.body);
    }
    commit(s, token, r)
}

fn link(s: &Service, token: &str, project: &str) -> (String, String) {
    let a = send(
        &agent(),
        "POST",
        &format!("{}/api/publish/projects/{project}/links", s.base),
        Some(token),
        br#"{"label":"reviewers"}"#,
    );
    assert_eq!(a.status, 200, "{}", a.body);
    (a.body["id"].as_str().unwrap().to_string(), a.body["token"].as_str().unwrap().to_string())
}

fn open(s: &Service, browser: &ureq::Agent, link_token: &str) -> Answer {
    send(browser, "POST", &format!("{}/api/view/session", s.base), None, json!({ "token": link_token }).to_string().as_bytes())
}

#[test]
fn a_link_opens_its_project_and_nothing_else_and_stops_when_revoked() {
    let s = service(None);
    let (pub_id, token) = s.share.add_publisher("desk").unwrap();
    let a = revision(
        &pub_id,
        "prj_a",
        1,
        None,
        &[("item:1/state", json!({ "name": "A item" }))],
        &[("report.txt", b"evidence of A")],
    );
    assert_eq!(publish(&s, &token, &a).status, 200);
    let b = revision(&pub_id, "prj_b", 1, None, &[("item:2/state", json!({ "name": "B item" }))], &[]);
    assert_eq!(publish(&s, &token, &b).status, 200);
    let (link_id, link_token) = link(&s, &token, "prj_a");

    // Opening the link gives a session of project A, in a cookie scripts cannot read.
    let viewer = browser();
    let opened = open(&s, &viewer, &link_token);
    assert_eq!(opened.status, 200, "{}", opened.body);
    assert_eq!(opened.body["project_id"], "prj_a");
    let cookie = &opened.headers["set-cookie"];
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict") && cookie.contains("Path=/api/view;"), "{cookie}");
    assert!(!cookie.contains(&link_token));

    // A: everything published.
    let project = get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None);
    assert_eq!(project.status, 200, "{}", project.body);
    assert_eq!(project.body["head"], 1);
    assert_eq!(project.headers["referrer-policy"], "no-referrer");
    assert_eq!(project.headers["cache-control"], "no-store");
    let manifest = get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/1", s.base), None);
    assert_eq!(manifest.status, 200);
    let record_sha = manifest.body["sections"]["states"][0]["sha256"].as_str().unwrap().to_string();
    let record = get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/1/records/{record_sha}", s.base), None);
    assert_eq!(record.body["name"], "A item");
    let blob_sha = sha256_hex(b"evidence of A");
    let blob = get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/1/blobs/{blob_sha}", s.base), None);
    assert_eq!(blob.bytes, b"evidence of A");
    assert_eq!(blob.headers["content-type"], "application/octet-stream");
    assert!(blob.headers["content-disposition"].starts_with("attachment;"));
    assert_eq!(blob.headers["content-security-policy"], "sandbox");
    assert_eq!(blob.headers["x-content-type-options"], "nosniff");
    // A blob is not served as a record, nor a record as a blob.
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/1/records/{blob_sha}", s.base), None).status, 404);

    // B: not reachable, and not told apart from a project that does not exist.
    let b_sha = sha256_hex(canonical(&json!({ "name": "B item" })).as_bytes());
    for path in [
        "/api/view/projects/prj_b".to_string(),
        format!("/api/view/projects/prj_b/revisions/1/records/{b_sha}"),
        "/api/view/projects/prj_none".to_string(),
    ] {
        let a = get(&viewer, &format!("{}{path}", s.base), None);
        assert_eq!(a.status, 401, "{path}: {}", a.body);
        assert_eq!(a.body["error"], "open the link again");
    }
    // A's record through B's path: no.
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_b/revisions/1/records/{record_sha}", s.base), None).status, 401);
    // No listing of projects.
    assert_eq!(get(&viewer, &format!("{}/api/view/projects", s.base), None).status, 404);

    // Nothing to change: the publisher's routes do not take the viewer's session, and the link's
    // token is no credential.
    for (method, path) in [
        ("POST", "/api/publish/projects/prj_a/revisions"),
        ("POST", "/api/publish/projects/prj_a/links"),
        ("POST", "/api/publish/projects/prj_a/withdraw"),
        ("DELETE", &format!("/api/publish/projects/prj_a/links/{link_id}")),
        ("GET", "/api/publish/projects/prj_a"),
    ] {
        assert_eq!(send(&viewer, method, &format!("{}{path}", s.base), None, b"{}").status, 401, "{method} {path}");
        assert_eq!(send(&viewer, method, &format!("{}{path}", s.base), Some(&link_token), b"{}").status, 401, "{method} {path}");
    }
    // Nor do the viewer's routes take the publisher's credential.
    assert_eq!(get(&agent(), &format!("{}/api/view/projects/prj_a", s.base), Some(&token)).status, 401);
    assert_eq!(open(&s, &agent(), &token).status, 401);

    // Revoked: the session already open stops at its next request, a download included.
    let revoked = send(&agent(), "DELETE", &format!("{}/api/publish/projects/prj_a/links/{link_id}", s.base), Some(&token), b"");
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/1/blobs/{blob_sha}", s.base), None).status, 401);
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None).status, 401);
    assert_eq!(open(&s, &browser(), &link_token).status, 401, "the link itself is dead");
    // Revoking again is fine (a repeated request after a lost answer).
    assert_eq!(
        send(&agent(), "DELETE", &format!("{}/api/publish/projects/prj_a/links/{link_id}", s.base), Some(&token), b"").status,
        200
    );
}

#[test]
fn a_rotated_link_replaces_the_old_one_and_a_withdrawal_closes_everything() {
    let s = service(None);
    let (pub_id, token) = s.share.add_publisher("desk").unwrap();
    let r1 = revision(&pub_id, "prj_a", 1, None, &[("x", json!(1))], &[]);
    assert_eq!(publish(&s, &token, &r1).status, 200);
    let (id, old) = link(&s, &token, "prj_a");
    let viewer = browser();
    assert_eq!(open(&s, &viewer, &old).status, 200);
    let rotated = send(&agent(), "POST", &format!("{}/api/publish/projects/prj_a/links/{id}/rotate", s.base), Some(&token), b"");
    assert_eq!(rotated.status, 200, "{}", rotated.body);
    let new = rotated.body["link"]["token"].as_str().unwrap();
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None).status, 401, "the old session ends");
    assert_eq!(open(&s, &browser(), &old).status, 401);
    let viewer = browser();
    assert_eq!(open(&s, &viewer, new).status, 200);
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None).status, 200);
    // The list shows links, never their tokens.
    let links = get(&agent(), &format!("{}/api/publish/projects/prj_a/links", s.base), Some(&token));
    assert_eq!(links.body["links"].as_array().unwrap().len(), 2);
    assert!(!links.body.to_string().contains("tgv_"));

    let w = send(&agent(), "POST", &format!("{}/api/publish/projects/prj_a/withdraw", s.base), Some(&token), b"");
    assert_eq!(w.status, 200);
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None).status, 401);
    assert_eq!(open(&s, &browser(), new).status, 401);
    // Published again later: it goes on after the last revision ever shown, never behind it.
    let behind = revision(&pub_id, "prj_a", 1, None, &[("x", json!(2))], &[]);
    assert_eq!(stage(&s, &token, &behind).status, 409);
    let again = revision(&pub_id, "prj_a", 2, None, &[("x", json!(2))], &[]);
    assert_eq!(publish(&s, &token, &again).status, 200);
    // The journal heads the revisions carried are kept, those from before the withdrawal too: what
    // a proof of the project is checked against. The publisher and a viewer of the project read them.
    let expected = json!([[1, format!("{:064x}", 1)], [2, format!("{:064x}", 2)]]);
    let heads = get(&agent(), &format!("{}/api/publish/projects/prj_a/journal-heads", s.base), Some(&token));
    assert_eq!(heads.status, 200, "{}", heads.body);
    let pairs =
        |a: &Answer| json!(a.body["heads"].as_array().unwrap().iter().map(|h| json!([h["n"], h["hash"]])).collect::<Vec<_>>());
    assert_eq!(pairs(&heads), expected);
    assert_eq!(heads.body["heads"][1]["revision"], 2);
    let (_, fresh) = link(&s, &token, "prj_a");
    let viewer = browser();
    assert_eq!(open(&s, &viewer, &fresh).status, 200);
    let seen = get(&viewer, &format!("{}/api/view/projects/prj_a/journal-heads", s.base), None);
    assert_eq!(seen.status, 200, "{}", seen.body);
    assert_eq!(pairs(&seen), expected);
    assert_eq!(get(&browser(), &format!("{}/api/view/projects/prj_a/journal-heads", s.base), None).status, 401);
    // Nobody removes one: the service's own store refuses.
    let db = rusqlite::Connection::open(s.dir.join("share.db")).unwrap();
    assert!(db.execute("DELETE FROM journal_heads", []).is_err());
    assert!(db.execute("UPDATE journal_heads SET hash = 'x'", []).is_err());
}

#[test]
fn a_revision_is_shown_whole_or_not_at_all() {
    let s = service(None);
    let (pub_id, token) = s.share.add_publisher("desk").unwrap();
    let r1 = revision(&pub_id, "prj_a", 1, None, &[("x", json!("one"))], &[("a.bin", b"aaaa")]);
    assert_eq!(publish(&s, &token, &r1).status, 200);
    let (_, link_token) = link(&s, &token, "prj_a");
    let viewer = browser();
    open(&s, &viewer, &link_token);

    // Revision 2 is staged, one of its two new objects sent: the viewer still sees revision 1.
    let big = vec![7u8; 100_000];
    let r2 = revision(&pub_id, "prj_a", 2, Some(1), &[("x", json!("two"))], &[("a.bin", b"aaaa"), ("big.bin", &big)]);
    let staged = stage(&s, &token, &r2);
    assert_eq!(staged.status, 200);
    let missing: Vec<String> =
        staged.body["missing"].as_array().unwrap().iter().map(|m| m["sha256"].as_str().unwrap().to_string()).collect();
    assert_eq!(missing.len(), 2, "a.bin is here already: {missing:?}");
    let record_sha = sha256_hex(canonical(&json!("two")).as_bytes());
    assert_eq!(put(&s, &token, "prj_a", &record_sha, 0, &r2.objects[&record_sha]).status, 200);
    let big_sha = sha256_hex(&big);
    // Half of the large one, then the connection is lost.
    assert_eq!(put(&s, &token, "prj_a", &big_sha, 0, &big[..50_000]).body["received"], 50_000);
    let refused = commit(&s, &token, &r2);
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(refused.body["error"].as_str().unwrap().contains("nothing of it is shown"));
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None).body["head"], 1);
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/2", s.base), None).status, 404);
    // A part sent at the wrong offset is refused; where it stands is asked, and the rest sent.
    assert_eq!(put(&s, &token, "prj_a", &big_sha, 0, &big[..10]).status, 409);
    let at = get(&agent(), &format!("{}/api/publish/projects/prj_a/objects/{big_sha}", s.base), Some(&token)).body["received"]
        .as_u64()
        .unwrap();
    assert_eq!(at, 50_000);
    assert_eq!(put(&s, &token, "prj_a", &big_sha, at, &big[at as usize..]).body["complete"], true);
    let done = commit(&s, &token, &r2);
    assert_eq!(done.status, 200, "{}", done.body);
    // The acknowledgment is lost: committing or staging the same revision again gives the same receipt.
    assert_eq!(commit(&s, &token, &r2).body["receipt"], done.body["receipt"]);
    let again = stage(&s, &token, &r2);
    assert_eq!(again.body["state"], "committed");
    assert_eq!(again.body["receipt"], done.body["receipt"]);
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None).body["head"], 2);
    // Both revisions stay readable.
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/1", s.base), None).status, 200);

    // Conflicts: other content under a shown number, a revision out of order, an older one.
    let other2 = revision(&pub_id, "prj_a", 2, Some(1), &[("x", json!("other"))], &[]);
    let c = stage(&s, &token, &other2);
    assert_eq!(c.status, 409);
    assert!(c.body["error"].as_str().unwrap().contains("already shown with other content"), "{}", c.body);
    let skips = revision(&pub_id, "prj_a", 4, Some(3), &[("x", json!("four"))], &[]);
    assert!(stage(&s, &token, &skips).body["error"].as_str().unwrap().contains("the service shows 2"));
    let wrong_parent = revision(&pub_id, "prj_a", 3, Some(1), &[("x", json!("three"))], &[]);
    assert_eq!(stage(&s, &token, &wrong_parent).status, 409);
    assert_eq!(get(&viewer, &format!("{}/api/view/projects/prj_a", s.base), None).body["head"], 2);

    // Bytes that do not match the digest are discarded, and never shown.
    let r3 = revision(&pub_id, "prj_a", 3, Some(2), &[("x", json!("three"))], &[("c.bin", b"cccc")]);
    stage(&s, &token, &r3);
    let c_sha = sha256_hex(b"cccc");
    let bad = put(&s, &token, "prj_a", &c_sha, 0, b"dddd");
    assert_eq!(bad.status, 422, "{}", bad.body);
    assert_eq!(
        get(&agent(), &format!("{}/api/publish/projects/prj_a/objects/{c_sha}", s.base), Some(&token)).body["received"],
        0
    );
    assert_eq!(commit(&s, &token, &r3).status, 409);
    // What the revision does not list is not taken.
    let stray = sha256_hex(b"stray");
    assert_eq!(put(&s, &token, "prj_a", &stray, 0, b"stray").status, 409);
}

#[test]
fn a_publisher_reaches_only_its_own_projects_and_objects() {
    let s = service(None);
    let (alice, alice_token) = s.share.add_publisher("alice").unwrap();
    let (bob, bob_token) = s.share.add_publisher("bob").unwrap();
    let secret = b"alice's private evidence";
    let a = revision(&alice, "prj_a", 1, None, &[], &[("private.txt", secret)]);
    assert_eq!(publish(&s, &alice_token, &a).status, 200);

    // Bob cannot publish to, look at, or link Alice's project.
    let as_bob = revision(&bob, "prj_a", 2, Some(1), &[], &[]);
    assert_eq!(stage(&s, &bob_token, &as_bob).status, 404);
    assert_eq!(get(&agent(), &format!("{}/api/publish/projects/prj_a/links", s.base), Some(&bob_token)).status, 404);
    assert_eq!(
        send(&agent(), "POST", &format!("{}/api/publish/projects/prj_a/withdraw", s.base), Some(&bob_token), b"").status,
        404
    );
    // A manifest naming another publisher is refused.
    assert_eq!(stage(&s, &bob_token, &revision(&alice, "prj_b", 1, None, &[], &[])).status, 422);

    // Bob lists the digest of Alice's evidence without having its bytes: the service asks him for
    // them, and his revision is not committed without them, so his link cannot read hers.
    let b = revision(&bob, "prj_b", 1, None, &[], &[("guess.txt", secret)]);
    let staged = stage(&s, &bob_token, &b);
    assert_eq!(staged.body["missing"].as_array().unwrap().len(), 1, "{}", staged.body);
    assert_eq!(commit(&s, &bob_token, &b).status, 409);
    let (_, bob_link) = link(&s, &bob_token, "prj_b");
    let viewer = browser();
    open(&s, &viewer, &bob_link);
    assert_eq!(
        get(&viewer, &format!("{}/api/view/projects/prj_b/revisions/1/blobs/{}", s.base, sha256_hex(secret)), None).status,
        404
    );

    // A revoked publisher can no longer publish; what it published stays readable.
    let (_, a_link) = link(&s, &alice_token, "prj_a");
    assert!(s.share.revoke_publisher(&alice).unwrap());
    assert_eq!(get(&agent(), &format!("{}/api/publish/whoami", s.base), Some(&alice_token)).status, 401);
    let viewer = browser();
    assert_eq!(open(&s, &viewer, &a_link).status, 200);
    assert_eq!(
        get(&viewer, &format!("{}/api/view/projects/prj_a/revisions/1/blobs/{}", s.base, sha256_hex(secret)), None).bytes,
        secret
    );
}

#[test]
fn a_revision_that_does_not_fit_is_refused_before_anything_is_sent() {
    let s = service(Some(10_000));
    let (pub_id, token) = s.share.add_publisher("desk").unwrap();
    let small = revision(&pub_id, "prj_a", 1, None, &[("x", json!(1))], &[("s.bin", &[1u8; 1000])]);
    assert_eq!(publish(&s, &token, &small).status, 200);
    let large = revision(&pub_id, "prj_a", 2, Some(1), &[("x", json!(2))], &[("l.bin", &[2u8; 20_000])]);
    let refused = stage(&s, &token, &large);
    assert_eq!(refused.status, 507, "{}", refused.body);
    assert_eq!(get(&agent(), &format!("{}/api/publish/projects/prj_a", s.base), Some(&token)).body["head"], 1);
}

#[test]
fn every_viewer_request_checks_its_link_again_not_only_its_session() {
    // Revoking through the API also ends the link's sessions. Here the link is marked revoked, and
    // later the project withdrawn, underneath, with the sessions left as they are: each request
    // must still look at the link and the project itself.
    let s = service(None);
    let (pub_id, token) = s.share.add_publisher("desk").unwrap();
    let r = revision(&pub_id, "prj_a", 1, None, &[("item:1/state", json!({ "name": "A item" }))], &[]);
    assert_eq!(publish(&s, &token, &r).status, 200);
    let db = rusqlite::Connection::open(s.dir.join("share.db")).unwrap();
    let url = format!("{}/api/view/projects/prj_a", s.base);

    let (link_id, link_token) = link(&s, &token, "prj_a");
    let viewer = browser();
    assert_eq!(open(&s, &viewer, &link_token).status, 200);
    assert_eq!(get(&viewer, &url, None).status, 200);
    db.execute("UPDATE links SET revoked_at = '2026-12-19T00:00:00.000Z' WHERE id = ?1", [&link_id]).unwrap();
    let sessions: i64 = db.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
    assert!(sessions > 0, "the session is still there");
    assert_eq!(get(&viewer, &url, None).status, 401, "a revoked link ends its open session");

    let (_, other) = link(&s, &token, "prj_a");
    let second = browser();
    assert_eq!(open(&s, &second, &other).status, 200);
    db.execute("UPDATE projects SET withdrawn_at = '2026-12-19T00:00:00.000Z' WHERE id = 'prj_a'", []).unwrap();
    assert_eq!(get(&second, &url, None).status, 401, "a withdrawn project ends open sessions");
}
