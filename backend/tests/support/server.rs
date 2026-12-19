//! A server on a free local port, and a plain HTTP/1.1 client that streams bodies both ways
//! (and can break a request off part-way, as a dropped connection does).

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

use serde_json::Value;
use tracegate::db::App;
use tracegate::http::{HttpOptions, router};

pub const TOKEN: &str = "a-test-token-of-this-run-0123456789";

pub struct Server {
    runtime: tokio::runtime::Runtime,
    pub addr: String,
}

impl Server {
    pub fn start(app: Arc<App>) -> Server {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let app_router = router(app, HttpOptions { static_dir: None, token: TOKEN.into(), mounted: vec![] });
        runtime.spawn(async move { axum::serve(listener, app_router).await });
        Server { runtime, addr }
    }

    pub fn stop(self) {
        self.runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    }

    fn send_head(&self, method: &str, path: &str, headers: &[(&str, String)], length: u64) -> TcpStream {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        let mut head = format!(
            "{method} /api{path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\nContent-Length: {length}\r\n",
            self.addr
        );
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).unwrap();
        stream
    }

    /// Sends `length` bytes of `body` and reads the whole answer.
    pub fn call(&self, method: &str, path: &str, headers: &[(&str, String)], body: &mut dyn Read, length: u64) -> Answer {
        let mut stream = self.send_head(method, path, headers, length);
        const PART: usize = 256 * 1024;
        let mut buffer = vec![0u8; PART];
        let mut sent = 0u64;
        while sent < length {
            let n = body.read(&mut buffer[..(length - sent).min(PART as u64) as usize]).unwrap();
            assert!(n > 0, "the body ended early");
            stream.write_all(&buffer[..n]).unwrap();
            sent += n as u64;
        }
        read_answer(stream, &mut |_| {})
    }

    /// Announces `length` bytes, sends `cut` of them and drops the connection.
    pub fn broken(&self, method: &str, path: &str, body: &mut dyn Read, length: u64, cut: u64) {
        let mut stream = self.send_head(method, path, &[], length);
        const PART: usize = 256 * 1024;
        let mut buffer = vec![0u8; PART];
        let mut sent = 0u64;
        while sent < cut {
            let n = body.read(&mut buffer[..(cut - sent).min(PART as u64) as usize]).unwrap();
            stream.write_all(&buffer[..n]).unwrap();
            sent += n as u64;
        }
        stream.flush().unwrap();
        stream.shutdown(std::net::Shutdown::Both).unwrap();
    }

    pub fn json(&self, method: &str, path: &str, body: Value) -> Answer {
        let text = if body.is_null() { String::new() } else { body.to_string() };
        self.call(method, path, &[("Content-Type", "application/json".into())], &mut text.as_bytes(), text.len() as u64)
    }

    /// GET, giving each part of the body to `sink` as it arrives (nothing is kept).
    pub fn stream(&self, path: &str, headers: &[(&str, String)], sink: &mut dyn FnMut(&[u8])) -> Answer {
        let stream = self.send_head("GET", path, headers, 0);
        read_answer(stream, sink)
    }
}

pub struct Answer {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&self.body)))
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

/// Reads an answer; a body over 1 MiB is only given to `sink`.
fn read_answer(stream: TcpStream, sink: &mut dyn FnMut(&[u8])) -> Answer {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let status: u16 = line.split_whitespace().nth(1).unwrap_or_else(|| panic!("no status line: {line:?}")).parse().unwrap();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let mut body = Vec::new();
    let chunked = headers.get("transfer-encoding").is_some_and(|v| v.contains("chunked"));
    let mut give = |bytes: &[u8], body: &mut Vec<u8>| {
        sink(bytes);
        if body.len() + bytes.len() <= 1024 * 1024 {
            body.extend_from_slice(bytes);
        }
    };
    const PART: usize = 256 * 1024;
    let mut buffer = vec![0u8; PART];
    if chunked {
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            let size = usize::from_str_radix(line.trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            let mut left = size;
            while left > 0 {
                let n = reader.read(&mut buffer[..left.min(PART)]).unwrap();
                assert!(n > 0);
                give(&buffer[..n], &mut body);
                left -= n;
            }
            line.clear();
            reader.read_line(&mut line).unwrap();
        }
    } else {
        loop {
            let n = reader.read(&mut buffer[..]).unwrap_or(0);
            if n == 0 {
                break;
            }
            give(&buffer[..n], &mut body);
        }
    }
    Answer { status, headers, body }
}

/// `length` bytes that look random and are the same each time.
pub struct Noise {
    state: u64,
    left: u64,
}

impl Noise {
    pub fn new(seed: u64, length: u64) -> Noise {
        Noise { state: seed | 1, left: length }
    }
    /// Skips the first `n` bytes.
    pub fn skip(mut self, n: u64) -> Noise {
        std::io::copy(&mut (&mut self).take(n), &mut std::io::sink()).unwrap();
        self
    }
}

impl Read for Noise {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = (out.len() as u64).min(self.left) as usize;
        for byte in &mut out[..n] {
            self.state ^= self.state << 13;
            self.state ^= self.state >> 7;
            self.state ^= self.state << 17;
            *byte = (self.state >> 32) as u8;
        }
        self.left -= n as u64;
        Ok(n)
    }
}

pub fn sha256_of(seed: u64, length: u64) -> String {
    tracegate::blobstore::digest(&mut Noise::new(seed, length)).unwrap().0
}
