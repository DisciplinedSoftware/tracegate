//! Where the bytes of documents and evidence are kept: content-addressed, immutable blobs.
//!
//! A blob is written by streaming it into a staging file (an *upload*, which survives a restart
//! and can be continued from where it stopped), then finished: its SHA-256 and length are
//! computed from the staged bytes, checked against what was declared, and the file is moved, in
//! one rename, to the name of its digest. The same content finished twice is kept once. Nothing
//! here holds a database transaction: the metadata that says who refers to a blob is in SQLite,
//! and is written after the bytes are in place.
//!
//! Keys are opaque to callers (`sha256:<hex>` names the content, an upload id names a staging
//! file); user-visible names and machine paths are not part of them, so another backend can be
//! put behind the same interface.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How much of a blob is read or written at a time: memory stays bounded whatever its size.
pub const CHUNK: usize = 256 * 1024;

/// A finished blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    pub sha256: String,
    pub size: u64,
    /// False when the same content was already kept: this one was not stored again.
    pub new: bool,
}

/// What an upload in progress has received.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Upload {
    pub id: String,
    pub received: u64,
    /// What the uploader said it would send, checked when it is finished.
    pub declared_size: Option<u64>,
    pub declared_sha256: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error("there is no upload '{0}'")]
    NoUpload(String),
    #[error("the upload '{0}' is still receiving a part; ask where it stands in a moment")]
    Busy(String),
    #[error("the upload has {received} bytes; continue from there, not from {offset}")]
    WrongOffset { received: u64, offset: u64 },
    #[error("the upload would be larger than the {declared} bytes declared")]
    TooLarge { declared: u64 },
    #[error("the upload has {received} bytes, not the {declared} declared")]
    WrongSize { received: u64, declared: u64 },
    #[error("the content has the SHA-256 {actual}, not {declared}")]
    WrongDigest { actual: String, declared: String },
    #[error("there is no blob {0}")]
    Missing(String),
    #[error("the stored blob {0} no longer has its SHA-256")]
    Corrupt(String),
    #[error("no space is left on the disk of the workspace")]
    Full,
    #[error("{0}")]
    Io(io::Error),
}

impl From<io::Error> for BlobError {
    fn from(e: io::Error) -> BlobError {
        // ENOSPC (28 on Linux and macOS); ERROR_DISK_FULL / ERROR_HANDLE_DISK_FULL on Windows.
        match e.raw_os_error() {
            Some(28) if cfg!(unix) => BlobError::Full,
            Some(39 | 112) if cfg!(windows) => BlobError::Full,
            _ => BlobError::Io(e),
        }
    }
}

pub type BlobResult<T> = std::result::Result<T, BlobError>;

pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Storage of immutable blobs. Implemented on the local file system; another backend keeps the
/// same keys and guarantees.
pub trait BlobStore: Send + Sync {
    /// Starts an upload.
    fn begin(&self, declared_size: Option<u64>, declared_sha256: Option<&str>) -> BlobResult<Upload>;
    /// What an upload has received so far: where to continue after an interruption.
    fn upload(&self, id: &str) -> BlobResult<Upload>;
    /// Appends what `from` gives, at `offset`, which must be what the upload has received.
    fn append(&self, id: &str, offset: u64, from: &mut dyn Read) -> BlobResult<Upload>;
    /// Checks the staged bytes against what was declared (and `sha256`, if given) and keeps them
    /// as the blob of their digest.
    fn finish(&self, id: &str, sha256: Option<&str>) -> BlobResult<BlobRef>;
    /// Drops an upload and what it received.
    fn abort(&self, id: &str) -> BlobResult<()>;
    /// Uploads that were started before `before` and not finished.
    fn stale_uploads(&self, before: SystemTime) -> BlobResult<Vec<(Upload, u64)>>;

    fn exists(&self, sha256: &str) -> bool;
    fn size(&self, sha256: &str) -> BlobResult<u64>;
    /// The blob, to read from (any range: it can be seeked).
    fn open(&self, sha256: &str) -> BlobResult<File>;
    /// Reads the whole blob and checks it still has its digest.
    fn verify(&self, sha256: &str) -> BlobResult<u64>;
    /// Every blob kept, with its size and when it was last written.
    fn list(&self) -> BlobResult<Vec<(String, u64, SystemTime)>>;
    /// Removes a blob. Only collection calls this, after it has checked nothing refers to it.
    fn remove(&self, sha256: &str) -> BlobResult<()>;
    /// The local file of a blob, for a server that streams it with range requests.
    fn path(&self, sha256: &str) -> PathBuf;
}

/// Blobs in a folder: `cas/<2 hex>/<sha256>` for content, `staging/<upload>.part` (and `.json`)
/// for uploads in progress.
pub struct LocalBlobStore {
    root: PathBuf,
    /// Uploads being written or finished: one call at a time each.
    busy: std::sync::Mutex<std::collections::HashSet<String>>,
}

/// One call's hold on an upload, released when dropped.
struct Hold<'a> {
    busy: &'a std::sync::Mutex<std::collections::HashSet<String>>,
    id: String,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        if let Ok(mut busy) = self.busy.lock() {
            busy.remove(&self.id);
        }
    }
}

impl LocalBlobStore {
    pub fn new(root: &Path) -> io::Result<LocalBlobStore> {
        std::fs::create_dir_all(root.join("cas"))?;
        std::fs::create_dir_all(root.join("staging"))?;
        Ok(LocalBlobStore { root: root.to_path_buf(), busy: Default::default() })
    }

    fn hold(&self, id: &str) -> BlobResult<Hold<'_>> {
        let mut busy = self.busy.lock().map_err(|_| BlobError::Io(io::Error::other("upload lock poisoned")))?;
        if !busy.insert(id.to_string()) {
            return Err(BlobError::Busy(id.to_string()));
        }
        Ok(Hold { busy: &self.busy, id: id.to_string() })
    }

    fn part(&self, id: &str) -> BlobResult<PathBuf> {
        // An upload id names a file of this folder and nothing else.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(BlobError::NoUpload(id.to_string()));
        }
        Ok(self.root.join("staging").join(format!("{id}.part")))
    }

    fn meta(&self, id: &str) -> BlobResult<PathBuf> {
        Ok(self.part(id)?.with_extension("json"))
    }

    fn content(&self, sha256: &str) -> BlobResult<PathBuf> {
        if !is_sha256(sha256) {
            return Err(BlobError::Missing(sha256.to_string()));
        }
        Ok(self.root.join("cas").join(&sha256[..2]).join(sha256))
    }

    fn read_upload(&self, id: &str) -> BlobResult<Upload> {
        let text = std::fs::read_to_string(self.meta(id)?).map_err(|_| BlobError::NoUpload(id.to_string()))?;
        let mut upload: Upload = serde_json::from_str(&text).map_err(|_| BlobError::NoUpload(id.to_string()))?;
        // What is on disk is what was received, whatever was written before a crash.
        upload.received = std::fs::metadata(self.part(id)?).map(|m| m.len()).map_err(|_| BlobError::NoUpload(id.to_string()))?;
        Ok(upload)
    }
}

/// SHA-256 and length of what `from` gives, read a chunk at a time.
pub fn digest(from: &mut dyn Read) -> io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; CHUNK];
    let mut size = 0u64;
    loop {
        let n = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buffer[..n]);
        size += n as u64;
    }
    Ok((hasher.finalize().iter().map(|b| format!("{b:02x}")).collect(), size))
}

impl BlobStore for LocalBlobStore {
    fn begin(&self, declared_size: Option<u64>, declared_sha256: Option<&str>) -> BlobResult<Upload> {
        if let Some(sha) = declared_sha256
            && !is_sha256(sha)
        {
            return Err(BlobError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the SHA-256 must be 64 lower-case hex digits",
            )));
        }
        let upload = Upload {
            id: format!("up_{}", uuid::Uuid::new_v4().simple()),
            received: 0,
            declared_size,
            declared_sha256: declared_sha256.map(str::to_string),
        };
        File::create(self.part(&upload.id)?)?;
        std::fs::write(self.meta(&upload.id)?, serde_json::to_vec(&upload).map_err(io::Error::other)?)?;
        Ok(upload)
    }

    fn upload(&self, id: &str) -> BlobResult<Upload> {
        self.read_upload(id)
    }

    fn append(&self, id: &str, offset: u64, from: &mut dyn Read) -> BlobResult<Upload> {
        let _hold = self.hold(id)?;
        let mut upload = self.read_upload(id)?;
        if offset != upload.received {
            return Err(BlobError::WrongOffset { received: upload.received, offset });
        }
        let mut file = OpenOptions::new().write(true).open(self.part(id)?)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut buffer = vec![0u8; CHUNK];
        loop {
            let n = match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    // What arrived before the connection broke is kept: the upload continues from there.
                    file.sync_data()?;
                    return Err(e.into());
                }
            };
            if let Some(declared) = upload.declared_size
                && upload.received + n as u64 > declared
            {
                // Nothing beyond the declared size is kept.
                file.set_len(upload.received)?;
                return Err(BlobError::TooLarge { declared });
            }
            file.write_all(&buffer[..n])?;
            upload.received += n as u64;
        }
        file.sync_data()?;
        Ok(upload)
    }

    fn finish(&self, id: &str, sha256: Option<&str>) -> BlobResult<BlobRef> {
        let _hold = self.hold(id)?;
        let upload = self.read_upload(id)?;
        if let Some(declared) = upload.declared_size
            && declared != upload.received
        {
            return Err(BlobError::WrongSize { received: upload.received, declared });
        }
        let part = self.part(id)?;
        let (actual, size) = digest(&mut File::open(&part)?)?;
        for declared in [upload.declared_sha256.as_deref(), sha256].into_iter().flatten() {
            if declared != actual {
                return Err(BlobError::WrongDigest { actual, declared: declared.to_string() });
            }
        }
        let target = self.content(&actual)?;
        std::fs::create_dir_all(target.parent().expect("a blob is in a folder"))?;
        let new = if target.exists() {
            // The same content is kept once. What is there is the same bytes, unless it was damaged:
            // then the fresh copy replaces it.
            match self.verify(&actual) {
                Ok(_) => {
                    std::fs::remove_file(&part)?;
                    // Stored again just now: collection leaves it alone for its grace period, as it
                    // would new content, until what refers to it is recorded.
                    let _ = File::options().write(true).open(&target).and_then(|f| f.set_modified(SystemTime::now()));
                    false
                }
                Err(_) => {
                    std::fs::rename(&part, &target)?;
                    true
                }
            }
        } else {
            match std::fs::rename(&part, &target) {
                Ok(()) => true,
                // Another upload of the same content finished first (Windows does not replace).
                Err(_) if target.exists() => {
                    let _ = std::fs::remove_file(&part);
                    let _ = File::options().write(true).open(&target).and_then(|f| f.set_modified(SystemTime::now()));
                    false
                }
                Err(e) => return Err(e.into()),
            }
        };
        let _ = std::fs::remove_file(self.meta(id)?);
        Ok(BlobRef { sha256: actual, size, new })
    }

    fn abort(&self, id: &str) -> BlobResult<()> {
        let _hold = self.hold(id)?;
        let _ = std::fs::remove_file(self.part(id)?);
        let _ = std::fs::remove_file(self.meta(id)?);
        Ok(())
    }

    fn stale_uploads(&self, before: SystemTime) -> BlobResult<Vec<(Upload, u64)>> {
        let mut stale = Vec::new();
        for entry in std::fs::read_dir(self.root.join("staging"))? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("part") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            let meta = std::fs::metadata(&path)?;
            if meta.modified()? >= before {
                continue;
            }
            let upload =
                self.read_upload(&id).unwrap_or(Upload { id, received: meta.len(), declared_size: None, declared_sha256: None });
            stale.push((upload, meta.len()));
        }
        Ok(stale)
    }

    fn exists(&self, sha256: &str) -> bool {
        self.content(sha256).is_ok_and(|p| p.is_file())
    }

    fn size(&self, sha256: &str) -> BlobResult<u64> {
        Ok(std::fs::metadata(self.content(sha256)?).map_err(|_| BlobError::Missing(sha256.to_string()))?.len())
    }

    fn open(&self, sha256: &str) -> BlobResult<File> {
        File::open(self.content(sha256)?).map_err(|_| BlobError::Missing(sha256.to_string()))
    }

    fn verify(&self, sha256: &str) -> BlobResult<u64> {
        let (actual, size) = digest(&mut self.open(sha256)?)?;
        if actual != sha256 {
            return Err(BlobError::Corrupt(sha256.to_string()));
        }
        Ok(size)
    }

    fn list(&self) -> BlobResult<Vec<(String, u64, SystemTime)>> {
        let mut all = Vec::new();
        for shard in std::fs::read_dir(self.root.join("cas"))? {
            let shard = shard?.path();
            if !shard.is_dir() {
                continue;
            }
            for entry in std::fs::read_dir(&shard)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().to_string();
                if is_sha256(&name) {
                    let meta = entry.metadata()?;
                    all.push((name, meta.len(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
                }
            }
        }
        all.sort();
        Ok(all)
    }

    fn remove(&self, sha256: &str) -> BlobResult<()> {
        match std::fs::remove_file(self.content(sha256)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn path(&self, sha256: &str) -> PathBuf {
        self.content(sha256).unwrap_or_else(|_| self.root.join("cas").join("none"))
    }
}

/// Stores `bytes` (small content, given whole) as a blob.
pub fn put_bytes(store: &dyn BlobStore, bytes: &[u8]) -> BlobResult<BlobRef> {
    let upload = store.begin(Some(bytes.len() as u64), None)?;
    store.append(&upload.id, 0, &mut io::Cursor::new(bytes))?;
    store.finish(&upload.id, None)
}

/// Stores the file at `path` as a blob, streaming it.
pub fn put_file(store: &dyn BlobStore, path: &Path) -> BlobResult<BlobRef> {
    let mut file = File::open(path)?;
    let upload = store.begin(None, None)?;
    let result = store.append(&upload.id, 0, &mut file).and_then(|_| store.finish(&upload.id, None));
    if result.is_err() {
        let _ = store.abort(&upload.id);
    }
    result
}

/// How long an unreferenced blob or an unfinished upload is left alone before collection may
/// take it: a blob is written before the metadata that refers to it.
pub const GRACE: Duration = Duration::from_secs(3600);
