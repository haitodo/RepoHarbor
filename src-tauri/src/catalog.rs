//! Destination content digests for the application's shared backup directory.
//! The caller holds its repository-backup.lock until the last catalog commit.
use filetime::FileTime;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

pub(crate) type Hash = [u8; 32];
const CATALOG_NAME: &str = "content-sha256-v1.json";

#[cfg(test)]
thread_local! { pub(crate) static DESTINATION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

fn catalog_path(root: &Path) -> PathBuf {
    root.join(crate::state::CONFIG_DIR).join(CATALOG_NAME)
}

fn normalized_key(rel: &Path) -> Option<String> {
    let mut out = String::new();
    for component in rel.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        if !out.is_empty() {
            out.push('/');
        }
        if cfg!(windows) {
            out.push_str(&part.to_lowercase());
        } else {
            out.push_str(part);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn path_eq(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn path_is_ancestor_or_eq(ancestor: &Path, target: &Path) -> bool {
    target.ancestors().any(|p| path_eq(p, ancestor))
}

fn payload_key(key: &str) -> bool {
    key.split_once('/').is_some_and(|(top, _)| {
        top.eq_ignore_ascii_case("Files") || top.eq_ignore_ascii_case("Repositories")
    })
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Stamp {
    size: u64,
    modified: (i64, u32),
    #[serde(default)]
    changed: Option<(i64, u32)>,
    identity: (u64, u64),
}

impl Stamp {
    fn from_metadata(_file: &File, meta: &fs::Metadata) -> Option<Self> {
        let time = FileTime::from_last_modification_time(meta);
        #[cfg(windows)]
        let (identity, changed) = {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
            };
            let mut info = FILE_BASIC_INFO::default();
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    _file.as_raw_handle(),
                    FileBasicInfo,
                    (&raw mut info).cast(),
                    std::mem::size_of_val(&info) as u32,
                )
            };
            // Windows FILETIME counts 100 ns ticks since 1601.
            let changed = (ok != 0 && info.ChangeTime > 0).then(|| {
                (
                    info.ChangeTime / 10_000_000 - 11_644_473_600,
                    (info.ChangeTime % 10_000_000) as u32 * 100,
                )
            });
            (crate::content_cache::file_identity(_file), changed)
        };
        #[cfg(unix)]
        let (identity, changed) = {
            use std::os::unix::fs::MetadataExt;
            (
                (meta.ino() != 0).then_some((meta.dev(), meta.ino())),
                Some((meta.ctime(), meta.ctime_nsec() as u32)),
            )
        };
        identity.map(|identity| Self {
            size: meta.len(),
            modified: (time.unix_seconds(), time.nanoseconds()),
            changed,
            identity,
        })
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Record {
    stamp: Stamp,
    hash: Hash,
}

pub(crate) struct Catalog {
    root: PathBuf,
    path: PathBuf,
    records: RefCell<BTreeMap<String, Record>>,
    dirty: std::cell::Cell<bool>,
    published: std::cell::Cell<bool>,
}

impl Catalog {
    /// Load a read-only snapshot for status checks without holding the lock across scans.
    pub fn for_status(root: &Path) -> Option<Self> {
        if root.as_os_str().is_empty() || !root.is_dir() {
            return None;
        }
        let _read = crate::state::try_lock_destination_read(root)?;
        let lock = File::open(crate::state::destination_lock_path(root)).ok()?;
        lock.try_lock_shared().ok()?;
        Self::open(root).ok()
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        Self::load(&root, catalog_path(&root))
    }

    pub(crate) fn load(root: &Path, path: PathBuf) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let path = crate::backup::resolved_path(&path)?;
        let records = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            root,
            path,
            published: (!records.is_empty()).into(),
            records: records.into(),
            dirty: false.into(),
        })
    }

    // Resolve links before granting trust. Config, logs, mirrors and retirement
    // archives have their own writers and are never treated as file-copy payloads.
    fn key(&self, path: &Path) -> Option<String> {
        let path = path.canonicalize().ok()?;
        self.relative_key(&path)
    }

    /// Limit folder-level optimizations to payloads under the locked common root.
    pub fn manages_folder(&self, path: &Path) -> bool {
        let Ok(path) = crate::backup::resolved_path(path) else {
            return false;
        };
        let Some(key) = self.relative_key(&path) else {
            return false;
        };
        payload_key(&key)
    }

    fn relative_key(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let first = rel.components().next()?.as_os_str();
        if [crate::state::CONFIG_DIR, "Logs", "GitMirror"]
            .iter()
            .any(|s| first.eq_ignore_ascii_case(s))
            || rel.components().any(|c| {
                c.as_os_str()
                    .eq_ignore_ascii_case(crate::sync::RETIRED_FOLDER)
            })
        {
            return None;
        }
        normalized_key(rel)
    }

    pub fn equal(&self, src: &Path, dest: &Path, strict: bool) -> io::Result<Option<bool>> {
        let Some(key) = self.key(dest) else {
            return Ok(None);
        };
        let saved = File::open(dest)?;
        let Some(stamp) = Stamp::from_metadata(&saved, &saved.metadata()?) else {
            return Ok(None);
        };
        let known = self
            .records
            .borrow()
            .get(&key)
            .filter(|r| !strict && r.stamp == stamp)
            .map(|r| r.hash);
        let hash = match known {
            Some(hash) => hash,
            None => {
                #[cfg(test)]
                DESTINATION_READS.set(DESTINATION_READS.get() + 1);
                let hash = hash_file(&saved)?;
                self.remember(key, Record { stamp, hash });
                hash
            }
        };
        let source = File::open(src)?;
        #[cfg(windows)]
        let actual = crate::content_cache::source_hash(src, &source, strict)?;
        #[cfg(not(windows))]
        let actual = hash_file(&source)?;
        Ok(Some(actual == hash))
    }

    fn remember(&self, key: String, record: Record) {
        let mut records = self.records.borrow_mut();
        if records.get(&key) != Some(&record) {
            records.insert(key, record);
            self.dirty.set(true);
        }
    }

    // Withdraw the old on-disk evidence BEFORE an overwrite or retirement. A
    // crash can lose the optimization, even if the replacement has identical
    // metadata. It cannot republish the old digest for the new bytes.
    pub fn before_write(&self, dest: &Path, subtree: bool) -> io::Result<()> {
        let resolved = crate::backup::resolved_path(dest)?;
        let conflicts = |managed: &Path| {
            path_eq(&resolved, managed) || (subtree && path_is_ancestor_or_eq(&resolved, managed))
        };
        if conflicts(&self.path)
            || conflicts(&crate::state::destination_lock_path(&self.root))
            || conflicts(&crate::state::backup_state_path(&self.root))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "保存先がアプリの管理ファイルと重なっています。",
            ));
        }
        let Some(key) = self.relative_key(&resolved) else {
            return Ok(());
        };
        self.invalidate(key, subtree)
    }

    // The caller resolved the parent under the common-root write lock. A regular
    // leaf in a payload directory cannot redirect the write to an app control file.
    pub fn before_file_in_resolved_parent(&self, dest: &Path) -> io::Result<()> {
        if let Some(key) = self.relative_key(dest).filter(|k| payload_key(k)) {
            let ordinary = match fs::symlink_metadata(dest) {
                Ok(meta) => meta.is_file() && !crate::sync::is_link(&meta),
                Err(e) => e.kind() == io::ErrorKind::NotFound,
            };
            if ordinary {
                return self.invalidate(key, false);
            }
        }
        self.before_write(dest, false)
    }

    fn invalidate(&self, key: String, subtree: bool) -> io::Result<()> {
        let mut records = self.records.borrow_mut();
        // Descendants are contiguous in the ordered map. Siblings such as
        // "docs-old" must survive invalidation of "docs".
        let mut descendants = Vec::new();
        if subtree {
            let prefix = format!("{key}/");
            descendants.extend(
                records
                    .range(prefix.clone()..)
                    .take_while(|(path, _)| path.starts_with(&prefix))
                    .map(|(path, _)| path.clone()),
            );
        }
        if descendants.is_empty() && !records.contains_key(&key) {
            return Ok(());
        }
        if self.published.get() {
            match fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            self.published.set(false);
        }
        records.remove(&key);
        for path in descendants {
            records.remove(&path);
        }
        self.dirty.set(true);
        Ok(())
    }

    pub fn copied(&self, source_mtime: std::time::SystemTime, dest: &Path) -> io::Result<()> {
        let source_time = FileTime::from_system_time(source_mtime);
        // The job verified this source timestamp while staging. Precise timestamps
        // need no digest, so avoid resolving the path and opening the installed file.
        if source_time.nanoseconds() != 0
            && fs::metadata(dest)
                .is_ok_and(|m| FileTime::from_last_modification_time(&m) == source_time)
        {
            return Ok(());
        }
        let Some(key) = self.key(dest) else {
            return Ok(());
        };
        let file = File::open(dest)?;
        let meta = file.metadata()?;
        let Some(stamp) = Stamp::from_metadata(&file, &meta) else {
            return Ok(());
        };
        self.remember(
            key,
            Record {
                stamp,
                hash: hash_file(&file)?,
            },
        );
        Ok(())
    }

    pub fn commit(&self) -> Result<(), String> {
        if self.dirty.get() {
            let records = self.records.borrow();
            if records.is_empty() {
                if self.published.get() {
                    match fs::remove_file(&self.path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(format!("{}: {e}", self.path.display())),
                    }
                    self.published.set(false);
                }
            } else {
                let json = serde_json::to_string(&*records).map_err(|e| e.to_string())?;
                crate::config::write_atomic(&self.path, &json)?;
                self.published.set(true);
            }
            self.dirty.set(false);
        }
        Ok(())
    }
}

pub(crate) fn hash_file(mut file: &File) -> io::Result<Hash> {
    let mut buffer = vec![0; 256 * 1024];
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buffer[..n]);
    }
}
