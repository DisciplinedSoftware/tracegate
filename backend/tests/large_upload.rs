//! A file larger than the 50 MiB a document could once be is streamed in over HTTP with bounded
//! memory: the transfer breaks off, the owner restarts, the upload goes on from where it stopped,
//! its digest is checked, and it comes back out, whole or by range. The same content stored again
//! is kept once; a damaged byte is found.
//!
//! This file holds a single test: it measures the peak memory of its whole process.

#[path = "support/server.rs"]
mod support;

use std::sync::Arc;

use serde_json::{Value, json};
use support::{Noise, Server, sha256_of};
use tracegate::db::App;

const LENGTH: u64 = 80 * 1024 * 1024;
const SEED: u64 = 0x5eed;

/// Peak resident memory of this process so far, in bytes (Linux).
fn peak_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? * 1024)
}

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input, "rest").unwrap_or_else(|e| panic!("{op}: {e}"))
}

#[test]
fn a_large_file_streams_in_resumes_after_a_restart_and_streams_out() {
    let dir = std::env::temp_dir().join(format!("tg-large-{}", uuid_like()));
    let expected = sha256_of(SEED, LENGTH);

    let app = Arc::new(App::open(&dir).unwrap());
    let p = run(
        &app,
        "process_create",
        json!({ "source": "name: Check\nnodes:\n  - { id: look, kind: \"bpmn:task\", name: Look }\n" }),
    );
    let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "x" }));
    let server = Server::start(app.clone());
    let before = peak_memory();

    // Declared up front: its length and digest.
    let begun = server.json("POST", "/uploads", json!({ "size": LENGTH, "sha256": expected }));
    assert_eq!(begun.status, 201, "{}", begun.text());
    let id = begun.json()["id"].as_str().unwrap().to_string();

    // The connection drops 30 MiB in.
    server.broken("PUT", &format!("/uploads/{id}?offset=0"), &mut Noise::new(SEED, LENGTH), LENGTH, 30 * 1024 * 1024);
    // What arrived is kept; wait for the part to be written out.
    let mut received = 0;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let now = server.json("GET", &format!("/uploads/{id}"), Value::Null).json()["received"].as_u64().unwrap();
        // Still busy: a part sent now is refused (409) rather than written beside it.
        let busy = server.call("PUT", &format!("/uploads/{id}?offset={now}"), &[], &mut &b""[..], 0);
        if busy.status == 200 && now == received {
            break;
        }
        received = now;
    }
    assert!(received > 0 && received <= 30 * 1024 * 1024, "received {received}");

    // The owner restarts.
    server.stop();
    drop(app);
    let app = Arc::new(App::open(&dir).unwrap());
    let server = Server::start(app.clone());
    let status = server.json("GET", &format!("/uploads/{id}"), Value::Null).json();
    assert_eq!(status["received"].as_u64().unwrap(), received, "{status}");

    // Sending from the wrong place is refused, with where to go on from.
    let wrong = server.call("PUT", &format!("/uploads/{id}?offset=0"), &[], &mut &b"x"[..], 1);
    assert_eq!(wrong.status, 409, "{}", wrong.text());
    assert!(wrong.text().contains(&format!("has {received} bytes")), "{}", wrong.text());

    // The rest.
    let rest = server.call(
        "PUT",
        &format!("/uploads/{id}?offset={received}"),
        &[],
        &mut Noise::new(SEED, LENGTH).skip(received),
        LENGTH - received,
    );
    assert_eq!(rest.status, 200, "{}", rest.text());
    assert_eq!(rest.json()["received"].as_u64().unwrap(), LENGTH);

    let doc = server.json(
        "POST",
        &format!("/uploads/{id}/finish"),
        json!({ "sha256": expected, "item_id": item["id"], "name": "trace.bin" }),
    );
    assert_eq!(doc.status, 201, "{}", doc.text());
    let doc = doc.json();
    assert_eq!(doc["size"].as_u64().unwrap(), LENGTH);
    assert_eq!(doc["sha256"], expected);
    let doc_id = doc["id"].as_str().unwrap().to_string();

    // A range of it.
    let part = server.stream(&format!("/documents/{doc_id}/content"), &[("Range", "bytes=1000000-1000999".into())], &mut |_| {});
    assert_eq!(part.status, 206);
    let mut wanted = vec![0u8; 1000];
    std::io::Read::read_exact(&mut Noise::new(SEED, LENGTH).skip(1_000_000), &mut wanted).unwrap();
    assert_eq!(part.body, wanted);

    // All of it, hashed as it arrives.
    let mut hasher = Hasher::default();
    let whole = server.stream(&format!("/documents/{doc_id}/content"), &[], &mut |bytes| hasher.update(bytes));
    assert_eq!(whole.status, 200);
    assert_eq!(hasher.finish(), expected);
    assert_eq!(whole.headers["x-content-sha256"], expected);

    // Memory stayed bounded: nowhere near the size of the file.
    if let (Some(before), Some(after)) = (before, peak_memory()) {
        let grown = after.saturating_sub(before);
        eprintln!("peak memory grew by {} KiB for {} MiB; {received} bytes survived the break", grown / 1024, LENGTH >> 20);
        assert!(grown < 40 * 1024 * 1024, "peak memory grew by {} MiB", grown / 1024 / 1024);
    }

    // The same content again, in one go: kept once.
    let again = server.json("POST", "/uploads", json!({})).json();
    let again_id = again["id"].as_str().unwrap();
    let sent = server.call("PUT", &format!("/uploads/{again_id}?offset=0"), &[], &mut Noise::new(SEED, LENGTH), LENGTH);
    assert_eq!(sent.status, 200);
    let copy = server.json("POST", &format!("/uploads/{again_id}/finish"), json!({ "item_id": item["id"], "name": "copy.bin" }));
    assert_eq!(copy.status, 201, "{}", copy.text());
    assert_eq!(copy.json()["sha256"], expected);
    let usage = run(&app, "storage_usage", json!({}));
    assert_eq!(usage["blobs"], 1, "{usage}");
    assert_eq!(usage["referenced"]["bytes"].as_u64().unwrap(), LENGTH);

    // A declared digest that does not match is refused, and the upload can be dropped.
    let bad = server.json("POST", "/uploads", json!({ "sha256": "0".repeat(64) })).json();
    let bad_id = bad["id"].as_str().unwrap();
    server.call("PUT", &format!("/uploads/{bad_id}?offset=0"), &[], &mut &b"something else"[..], 14);
    let refused = server.json("POST", &format!("/uploads/{bad_id}/finish"), json!({ "item_id": item["id"], "name": "x" }));
    assert_eq!(refused.status, 400, "{}", refused.text());
    assert!(refused.text().contains("not 0000"), "{}", refused.text());
    assert_eq!(server.json("DELETE", &format!("/uploads/{bad_id}"), Value::Null).status, 204);
    assert_eq!(server.json("GET", &format!("/uploads/{bad_id}"), Value::Null).status, 404);

    // One byte damaged on disk, its length unchanged: found.
    let stored = app.blobs.path(&expected);
    let mut bytes = std::fs::OpenOptions::new().read(true).write(true).open(&stored).unwrap();
    use std::io::{Seek, Write};
    bytes.seek(std::io::SeekFrom::Start(LENGTH / 2)).unwrap();
    bytes.write_all(b"\0\xff").unwrap();
    drop(bytes);
    let checked = server.json("GET", &format!("/documents/{doc_id}/verify"), Value::Null).json();
    assert_eq!(checked["intact"], false, "{checked}");
    let all = server.json("GET", "/storage/verify", Value::Null).json();
    assert_eq!(all["intact"], false);
    let referred = all["damaged"][0]["referred_by"].as_array().unwrap();
    assert_eq!(referred.len(), 2, "{all}");

    server.stop();
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// SHA-256 over the parts of a body, as they arrive.
#[derive(Default)]
struct Hasher(sha2::Sha256);

impl Hasher {
    fn update(&mut self, bytes: &[u8]) {
        sha2::Digest::update(&mut self.0, bytes);
    }
    fn finish(&mut self) -> String {
        sha2::Digest::finalize_reset(&mut self.0).iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn uuid_like() -> String {
    format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
}
