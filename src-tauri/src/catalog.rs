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
    ledger: Option<crate::ledger::Ledger>,
    // Release the SQLite connection and the file lock before waking a waiting writer.
    status_lock: Option<(Option<File>, crate::state::DestinationReadGuard)>,
    root: PathBuf,
    path: PathBuf,
    records: RefCell<BTreeMap<String, Record>>,
    loaded: std::cell::Cell<bool>,
    dirty: std::cell::Cell<bool>,
    published: std::cell::Cell<bool>,
}

impl Catalog {
    pub(crate) fn ledger(&self) -> Option<&crate::ledger::Ledger> {
        self.ledger.as_ref()
    }

    pub(crate) fn open_with_ledger(root: &Path) -> Result<Self, String> {
        let mut catalog = Self::deferred(root, catalog_path(root)).map_err(|e| e.to_string())?;
        catalog.ledger = crate::ledger::Ledger::open(root, false)?;
        Ok(catalog)
    }

    pub(crate) fn status(root: &Path) -> Result<Option<Self>, String> {
        if root.as_os_str().is_empty() || !root.is_dir() {
            return Ok(None);
        }
        let read = crate::state::try_lock_destination_read(root)
            .ok_or("保存先のバックアップが進行中です。")?;
        let lock = match File::open(crate::state::destination_lock_path(root)) {
            Ok(file) => {
                file.try_lock_shared()
                    .map_err(|e| format!("保存先を確認できません: {e}"))?;
                Some(file)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let mut catalog = Self::deferred(root, catalog_path(root)).map_err(|e| e.to_string())?;
        if lock.is_some() {
            catalog.ledger = crate::ledger::Ledger::open(root, true)?;
        }
        catalog.status_lock = Some((lock, read));
        Ok(Some(catalog))
    }

    /// Load a read-only snapshot for status checks without holding the lock across scans.
    #[cfg(test)]
    pub fn for_status(root: &Path) -> Option<Self> {
        if root.as_os_str().is_empty() || !root.is_dir() {
            return None;
        }
        let _read = crate::state::try_lock_destination_read(root)?;
        let lock = File::open(crate::state::destination_lock_path(root)).ok()?;
        lock.try_lock_shared().ok()?;
        Self::open(root).ok()
    }

    #[cfg(test)]
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        Self::load(&root, catalog_path(&root))
    }

    #[cfg(test)]
    pub(crate) fn load(root: &Path, path: PathBuf) -> io::Result<Self> {
        let catalog = Self::deferred(root, path)?;
        catalog.read_records()?;
        Ok(catalog)
    }

    fn deferred(root: &Path, path: PathBuf) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let path = crate::backup::resolved_path(&path)?;
        Ok(Self {
            ledger: None,
            status_lock: None,
            root,
            path,
            published: false.into(),
            loaded: false.into(),
            records: RefCell::default(),
            dirty: false.into(),
        })
    }

    // A clean SQLite comparison never needs the legacy JSON digest catalog.
    fn read_records(&self) -> io::Result<()> {
        if !self.loaded.get() {
            let records = match fs::read(&self.path) {
                Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
                Err(e) => return Err(e),
            };
            self.published.set(!records.is_empty());
            *self.records.borrow_mut() = records;
            self.loaded.set(true);
        }
        Ok(())
    }

    // Resolve links before granting trust. Config, logs, mirrors and retirement
    // archives have their own writers and are never treated as file-copy payloads.
    fn key(&self, path: &Path) -> Option<String> {
        let path = path.canonicalize().ok()?;
        self.relative_key(&path)
    }

    /// Limit folder-level optimizations to payloads under the locked common root.
    pub fn manages_folder(&self, path: &Path) -> bool {
        self.manages_payload_root(path, false)
    }

    pub(crate) fn manages_payload_root(&self, path: &Path, explicit: bool) -> bool {
        let Ok(path) = crate::backup::resolved_path(path) else {
            return false;
        };
        let Some(key) = self.relative_key(&path) else {
            return false;
        };
        payload_key(&key)
            || (explicit
                && ["Files", "Repositories"]
                    .iter()
                    .any(|n| key.eq_ignore_ascii_case(n)))
    }

    fn relative_key(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        if Self::reserved(rel) {
            return None;
        }
        normalized_key(rel)
    }

    fn reserved(relative: &Path) -> bool {
        relative.components().next().is_some_and(|c| {
            [crate::state::CONFIG_DIR, "Logs", "GitMirror"]
                .iter()
                .any(|name| c.as_os_str().eq_ignore_ascii_case(name))
        }) || relative.components().any(|c| {
            c.as_os_str()
                .eq_ignore_ascii_case(crate::sync::RETIRED_FOLDER)
        })
    }

    pub(crate) fn check_output(&self, path: &Path, subtree: bool) -> io::Result<()> {
        let resolved = crate::backup::resolved_path(path)?;
        if (subtree && self.root.starts_with(&resolved))
            || resolved.strip_prefix(&self.root).is_ok_and(Self::reserved)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "保存先がアプリの管理領域と重なっています: {}",
                    path.display()
                ),
            ));
        }
        Ok(())
    }

    pub fn equal(&self, src: &Path, dest: &Path, strict: bool) -> io::Result<Option<bool>> {
        check_status(Some(self))?;
        if strict && (self.ledger.is_some() || self.status_lock.is_some()) {
            return Ok(None); // caller compares both open files directly
        }
        let Some(key) = self.key(dest) else {
            return Ok(None);
        };
        let saved = File::open(dest)?;
        let Some(stamp) = Stamp::from_metadata(&saved, &saved.metadata()?) else {
            return Ok(None);
        };
        self.read_records()?;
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
                let hash = hash_file(&saved, Some(self))?;
                self.remember(key, Record { stamp, hash });
                hash
            }
        };
        let source = File::open(src)?;
        #[cfg(windows)]
        let actual = crate::content_cache::source_hash(src, &source, strict, Some(self))?;
        #[cfg(not(windows))]
        let actual = hash_file(&source, Some(self))?;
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
        self.check_output(dest, subtree)?;
        let resolved = crate::backup::resolved_path(dest)?;
        let conflicts = |managed: &Path| {
            path_eq(&resolved, managed) || (subtree && path_is_ancestor_or_eq(&resolved, managed))
        };
        if conflicts(&self.path)
            || conflicts(&crate::state::destination_lock_path(&self.root))
            || conflicts(&crate::state::backup_state_path(&self.root))
            || [
                "backup-ledger.sqlite3",
                "backup-ledger.sqlite3-journal",
                "backup-ledger.sqlite3-wal",
                "backup-ledger.sqlite3-shm",
            ]
            .iter()
            .any(|name| conflicts(&self.root.join(crate::state::CONFIG_DIR).join(name)))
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
        self.read_records()?;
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
        if self.ledger.is_some() && self.manages_folder(dest) {
            return Ok(());
        }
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
        self.read_records()?;
        self.remember(
            key,
            Record {
                stamp,
                hash: hash_file(&file, None)?,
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

pub(crate) fn check_status(catalog: Option<&Catalog>) -> io::Result<()> {
    if catalog
        .and_then(|catalog| catalog.status_lock.as_ref())
        .is_some_and(|(_, read)| read.should_yield())
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "バックアップを開始するため保存先の状態確認を中断しました。",
        ));
    }
    Ok(())
}

pub(crate) fn hash_file(mut file: &File, catalog: Option<&Catalog>) -> io::Result<Hash> {
    let mut buffer = vec![0; 256 * 1024];
    let mut hash = Sha256::new();
    loop {
        check_status(catalog)?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buffer[..n]);
    }
}
