//! Source observations for a completely reconciled output scope. The caller
//! holds the common destination lock until publications and commits finish.
use crate::backup::resolved_path;
use crate::copy_engine::destination_key;
use crate::sync::{is_link, Entry, Tree};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const NAME: &str = "backup-ledger.sqlite3";
const APPLICATION_ID: i32 = 0x52484c47; // RHLG
const VERSION: i32 = 1;
const SCHEMA: &str = "
    CREATE TABLE ledger_info (
        singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
        uuid TEXT NOT NULL,
        medium TEXT NOT NULL
    );
    CREATE TABLE targets (
        id TEXT PRIMARY KEY,
        output TEXT NOT NULL,
        policy TEXT,
        token TEXT,
        complete INTEGER NOT NULL DEFAULT 0 CHECK(complete IN (0, 1)),
        entries INTEGER NOT NULL DEFAULT 0 CHECK(entries >= 0)
    );
    CREATE TABLE source_entries (
        target TEXT NOT NULL REFERENCES targets(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        kind INTEGER NOT NULL CHECK(kind IN (0, 1)),
        size INTEGER NOT NULL CHECK(size >= 0),
        sec INTEGER NOT NULL,
        nano INTEGER NOT NULL CHECK(nano BETWEEN 0 AND 999999999),
        dirty INTEGER NOT NULL CHECK(dirty IN (0, 1)),
        PRIMARY KEY(target, path)
    ) WITHOUT ROWID;
";

pub(crate) struct Ledger {
    db: Connection,
    root: PathBuf,
    pub(crate) overlaps_invalidated: std::cell::Cell<bool>,
}

fn db_error(err: impl std::fmt::Display) -> String {
    format!("バックアップ台帳 ({NAME}): {err}")
}

#[cfg(windows)]
fn medium(root: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::*;

    let dir = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(root)?;
    let mut serial = 0;
    // Both queries refer to the same open directory, including for mounted volumes.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            dir.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let name = crate::content_cache::volume_path(&dir)
        .ok_or_else(|| io::Error::other("ボリュームの GUID パスを取得できません。"))?;
    let mut hash = Sha256::new();
    hash.update(serial.to_le_bytes());
    for unit in name {
        hash.update(unit.to_le_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(unix)]
fn medium(root: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let stat = root.metadata()?;
    Ok(format!("{}:{}", stat.dev(), stat.ino()))
}

fn regular_path(path: &Path, directory: bool) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if !is_link(&m) && (if directory { m.is_dir() } else { m.is_file() }) => Ok(true),
        Ok(_) => Err(db_error(format!(
            "管理パスの種類を確認できません: {}",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(db_error(e)),
    }
}

pub(crate) fn valid_component(name: &str) -> bool {
    crate::backup::valid_file_name(name) && !name.eq_ignore_ascii_case(crate::sync::RETIRED_FOLDER)
}

fn encode_path(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for c in path.components() {
        if let Component::Normal(part) = c {
            if let Some(name) = part.to_str().filter(|s| valid_component(s)) {
                parts.push(name);
                continue;
            }
        }
        return Err(db_error(format!(
            "項目の相対パスが無効です: {}",
            path.display()
        )));
    }
    if parts.is_empty() {
        return Err(db_error("項目のパスが空です。"));
    }
    Ok(parts.join("/"))
}

fn decode_path(text: &str) -> Result<PathBuf, String> {
    let mut path = PathBuf::new();
    for name in text.split('/') {
        if !valid_component(name) {
            return Err(db_error("記録された相対パスが無効です。"));
        }
        path.push(name);
    }
    Ok(path)
}

fn timestamp(seconds: i64, nanos: u32) -> Option<SystemTime> {
    if nanos >= 1_000_000_000 {
        return None;
    }
    let whole = Duration::from_secs(seconds.unsigned_abs());
    let epoch = if seconds < 0 {
        UNIX_EPOCH.checked_sub(whole)?
    } else {
        UNIX_EPOCH.checked_add(whole)?
    };
    epoch.checked_add(Duration::from_nanos(nanos.into()))
}

impl Ledger {
    pub(crate) fn open(root: &Path, read_only: bool) -> Result<Option<Self>, String> {
        let root = root.canonicalize().map_err(db_error)?;
        let dir = root.join(crate::state::CONFIG_DIR);
        if !regular_path(&dir, true)? {
            if read_only {
                return Ok(None);
            }
            fs::create_dir(&dir).map_err(db_error)?;
        }
        let path = dir.join(NAME);
        let exists = regular_path(&path, false)?;
        let mut has_sidecar = false;
        for suffix in ["-journal", "-wal", "-shm"] {
            has_sidecar |= regular_path(&dir.join(format!("{NAME}{suffix}")), false)?;
        }
        if !exists && has_sidecar {
            return Err(db_error("台帳本体がなく、復旧用ファイルが残っています。"));
        }
        if !exists && read_only {
            return Ok(None);
        }
        let identity = match medium(&root) {
            Ok(value) => value,
            Err(_) if !exists => return Ok(None), // e.g. UNC with no local volume identity
            Err(e) => return Err(db_error(format!("保存先の媒体を識別できません: {e}"))),
        };
        let flags = if read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
        } | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let connect = || Connection::open_with_flags(&path, flags);
        let db = connect().map_err(db_error)?;
        let header = |db: &Connection| -> rusqlite::Result<(i32, i32)> {
            Ok((
                db.query_one("PRAGMA application_id", [], |r| r.get(0))?,
                db.query_one("PRAGMA user_version", [], |r| r.get(0))?,
            ))
        };
        let (db, new) = match header(&db) {
            Ok((APPLICATION_ID, VERSION)) => (db, false),
            Ok((0, 0)) if !exists || path.metadata().is_ok_and(|m| m.len() == 0) => {
                if read_only {
                    return Ok(None);
                }
                (db, true)
            }
            Ok((APPLICATION_ID, version)) => {
                return Err(db_error(format!(
                    "形式バージョン {version} に対応したアプリが必要です。"
                )))
            }
            Ok(_) => return Err(db_error("既存ファイルは RepoHarbor の台帳ではありません。")),
            Err(e)
                if !read_only
                    && !has_sidecar
                    && matches!(
                        e.sqlite_error_code(),
                        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
                    ) =>
            {
                // Keep the damaged database intact. Never detach a journal from
                // its original database, even when SQLite cannot recover it.
                drop(db);
                let diagnostic = dir.join(format!("{NAME}.damaged-{}", uuid::Uuid::new_v4()));
                fs::rename(&path, diagnostic).map_err(db_error)?;
                (connect().map_err(db_error)?, true)
            }
            Err(e) => return Err(db_error(e)),
        };
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")
            .map_err(db_error)?;
        if !read_only {
            db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")
                .map_err(db_error)?;
        }
        if new {
            let tx = db.unchecked_transaction().map_err(db_error)?;
            tx.execute_batch(SCHEMA).map_err(db_error)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)
                .map_err(db_error)?;
            tx.pragma_update(None, "user_version", VERSION)
                .map_err(db_error)?;
            tx.execute(
                "INSERT INTO ledger_info VALUES(1,?1,?2)",
                params![uuid::Uuid::new_v4().to_string(), identity],
            )
            .map_err(db_error)?;
            tx.commit().map_err(db_error)?;
        } else {
            let recorded: String = db
                .query_one(
                    "SELECT medium FROM ledger_info WHERE singleton=1",
                    [],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if recorded != identity {
                if read_only {
                    return Ok(None);
                }
                let tx = db.unchecked_transaction().map_err(db_error)?;
                tx.execute("DELETE FROM targets", []).map_err(db_error)?;
                tx.execute(
                    "UPDATE ledger_info SET medium=?1 WHERE singleton=1",
                    [&identity],
                )
                .map_err(db_error)?;
                tx.commit().map_err(db_error)?;
            }
        }
        Ok(Some(Self {
            db,
            root,
            overlaps_invalidated: false.into(),
        }))
    }

    pub(crate) fn load(
        &self,
        id: &str,
        policy: &str,
        dest: &Path,
    ) -> Result<Option<(Tree, Option<String>)>, String> {
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let header: Option<(usize, Option<String>)> = tx
            .query_row(
                "SELECT entries,token FROM targets WHERE id=?1 AND policy=?2 AND output=?3 AND complete=1",
                params![id, policy, self.payload(dest)?],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        let Some((count, token)) = header else {
            return Ok(None);
        };
        let mut tree = Tree::new();
        let mut stmt = tx
            .prepare("SELECT path,kind,size,sec,nano,dirty FROM source_entries WHERE target=?1")
            .map_err(db_error)?;
        let mut rows = stmt.query([id]).map_err(db_error)?;
        while let Some(row) = rows.next().map_err(db_error)? {
            let name: String = row.get(0).map_err(db_error)?;
            let entry = match row.get::<_, i32>(1).map_err(db_error)? {
                0 => Entry::Directory,
                1 => Entry::File {
                    size: row.get(2).map_err(db_error)?,
                    modified: timestamp(
                        row.get(3).map_err(db_error)?,
                        row.get(4).map_err(db_error)?,
                    )
                    .ok_or_else(|| db_error("項目の更新日時が無効です。"))?,
                    git_dirty: row.get(5).map_err(db_error)?,
                },
                _ => return Err(db_error("項目の種類が無効です。")),
            };
            tree.insert(decode_path(&name)?, entry);
        }
        if tree.len() != count {
            return Err(db_error("台帳の項目数が一致しません。"));
        }
        Ok(Some((tree, token)))
    }

    // Resolve once per target. An ancestor of the common root affects every target.
    fn output(&self, dest: &Path) -> Result<Option<String>, String> {
        let dest = destination_key(&resolved_path(dest).map_err(db_error)?);
        let root = destination_key(&self.root);
        if root.starts_with(&dest) {
            return Ok(Some(String::new()));
        }
        dest.strip_prefix(&root).ok().map(encode_path).transpose()
    }

    fn invalidate_in(
        db: &Connection,
        output: &str,
        current: Option<&str>,
    ) -> rusqlite::Result<usize> {
        db.execute(
            "UPDATE targets SET complete=0 WHERE complete=1 AND id IS NOT ?2 AND
            (?1='' OR output=?1 OR instr(output,?1||'/')=1 OR instr(?1,output||'/')=1)",
            params![output, current],
        )
    }

    pub(crate) fn invalidate(&self, dest: &Path) -> Result<(), String> {
        if let Some(output) = self.output(dest)? {
            if Self::invalidate_in(&self.db, &output, None).map_err(db_error)? > 0 {
                self.overlaps_invalidated.set(true);
            }
        }
        Ok(())
    }

    fn payload(&self, dest: &Path) -> Result<String, String> {
        self.output(dest)?
            .filter(|key| {
                key.split('/').next().is_some_and(|top| {
                    top.eq_ignore_ascii_case("Files") || top.eq_ignore_ascii_case("Repositories")
                })
            })
            .ok_or_else(|| db_error("管理された保存先を確認できません。"))
    }

    pub(crate) fn advance(
        &self,
        id: &str,
        policy: &str,
        token: Option<&str>,
    ) -> Result<(), String> {
        let matched = self
            .db
            .execute(
                "UPDATE targets SET token=?3 WHERE id=?1 AND policy=?2 AND complete=1",
                params![id, policy, token],
            )
            .map_err(db_error)?;
        if matched != 1 {
            return Err(db_error("検証位置の更新対象が一致しません。"));
        }
        Ok(())
    }

    pub(crate) fn begin(&self, id: &str, dest: &Path) -> Result<(), String> {
        let output = self.payload(dest)?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        let overlaps = Self::invalidate_in(&tx, &output, Some(id)).map_err(db_error)?;
        tx.execute(
            "INSERT INTO targets(id,output) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET
            output=excluded.output,complete=0,token=NULL",
            params![id, output],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        if overlaps > 0 {
            self.overlaps_invalidated.set(true);
        }
        Ok(())
    }

    pub(crate) fn finish(
        &self,
        id: &str,
        dest: &Path,
        policy: &str,
        tree: &Tree,
        token: Option<&str>,
    ) -> Result<(), String> {
        let output = self.payload(dest)?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        // A physical comparison can verify an existing output without modifying it.
        // In that case only this target changes, and overlapping snapshots stay valid.
        tx.execute(
            "INSERT INTO targets(id,output,policy,token,entries,complete)
                 VALUES(?1,?2,?3,?4,?5,1) ON CONFLICT(id) DO UPDATE SET
                 output=excluded.output,policy=excluded.policy,token=excluded.token,
                 entries=excluded.entries,complete=1",
            params![id, output, policy, token, tree.len()],
        )
        .map_err(db_error)?;
        tx.execute("DELETE FROM source_entries WHERE target=?1", [id])
            .map_err(db_error)?;
        let mut insert = tx
            .prepare("INSERT INTO source_entries VALUES(?1,?2,?3,?4,?5,?6,?7)")
            .map_err(db_error)?;
        for (path, entry) in tree {
            let (kind, size, sec, nano, dirty) = match entry {
                Entry::Directory => (0, 0, 0, 0, false),
                Entry::File {
                    size,
                    modified,
                    git_dirty,
                } => {
                    let time = filetime::FileTime::from_system_time(*modified);
                    (
                        1,
                        *size,
                        time.unix_seconds(),
                        time.nanoseconds(),
                        *git_dirty,
                    )
                }
            };
            insert
                .execute(params![
                    id,
                    encode_path(path)?,
                    kind,
                    size,
                    sec,
                    nano,
                    dirty
                ])
                .map_err(db_error)?;
        }
        drop(insert);
        tx.commit().map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, Ledger, Tree) {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("Files").join("Videos");
        let tree = Tree::from([
            (PathBuf::from("empty"), Entry::Directory),
            (
                PathBuf::from("clip.mp4"),
                Entry::File {
                    size: 8193,
                    modified: UNIX_EPOCH - Duration::from_nanos(100),
                    git_dirty: false,
                },
            ),
        ]);
        let ledger = Ledger::open(root.path(), false).unwrap().unwrap();
        (root, dest, ledger, tree)
    }

    #[test]
    fn read_only_open_never_initializes_and_cursor_update_preserves_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        assert!(Ledger::open(temp.path(), true).unwrap().is_none());
        assert!(!temp.path().join("Config").exists());
        let (root, dest, ledger, tree) = fixture();
        ledger.begin("a", &dest).unwrap();
        ledger
            .finish("a", &dest, "policy", &tree, Some("old"))
            .unwrap();
        ledger.advance("a", "policy", Some("new")).unwrap();
        drop(ledger);
        let read = Ledger::open(root.path(), true).unwrap().unwrap();
        assert!(read.load("a", "other", &dest).unwrap().is_none());
        let (saved, token) = read.load("a", "policy", &dest).unwrap().unwrap();
        assert!(saved == tree);
        assert_eq!(token.as_deref(), Some("new"));
        assert!(read.begin("a", &dest).is_err());
    }

    #[test]
    fn interruption_invalidates_ancestors_and_descendants_but_preserves_siblings() {
        let (root, dest, ledger, tree) = fixture();
        for (id, path) in [
            ("nested", dest.join("nested")),
            ("sibling", dest.with_file_name("Videos-old")),
        ] {
            ledger.begin(id, &path).unwrap();
            ledger.finish(id, &path, "p", &tree, None).unwrap();
        }
        ledger.begin("new", &dest).unwrap();
        drop(ledger); // simulate interruption before filesystem publication
        let ledger = Ledger::open(root.path(), false).unwrap().unwrap();
        assert!(ledger.load("new", "p", &dest).unwrap().is_none());
        assert!(ledger
            .load("nested", "p", &dest.join("nested"))
            .unwrap()
            .is_none());
        assert!(ledger
            .load("sibling", "p", &dest.with_file_name("Videos-old"))
            .unwrap()
            .is_some());
        ledger.finish("new", &dest, "p", &tree, None).unwrap();
        ledger.invalidate(&dest.join("one")).unwrap();
        assert!(ledger.load("new", "p", &dest).unwrap().is_none());
        assert!(ledger
            .load("sibling", "p", &dest.with_file_name("Videos-old"))
            .unwrap()
            .is_some());
    }

    #[test]
    fn failed_final_transaction_cannot_publish_partial_rows() {
        let (_root, dest, ledger, tree) = fixture();
        ledger.begin("a", &dest).unwrap();
        ledger
            .db
            .execute_batch(
                "CREATE TRIGGER fail_insert BEFORE INSERT ON source_entries
            WHEN NEW.path='empty' BEGIN SELECT RAISE(ABORT, 'simulated full disk'); END;",
            )
            .unwrap();
        assert!(ledger.finish("a", &dest, "p", &tree, None).is_err());
        assert!(ledger.load("a", "p", &dest).unwrap().is_none());
        assert_eq!(
            ledger
                .db
                .query_one("SELECT count(*) FROM source_entries", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        ledger.db.execute_batch("DROP TRIGGER fail_insert").unwrap();
        ledger.finish("a", &dest, "p", &tree, None).unwrap();
        ledger
            .db
            .execute(
                "UPDATE source_entries SET path='../outside' WHERE path='empty'",
                [],
            )
            .unwrap();
        assert!(ledger.load("a", "p", &dest).is_err());
    }

    #[test]
    fn changed_medium_requires_reconciliation_and_future_schema_is_preserved() {
        let (root, dest, ledger, tree) = fixture();
        ledger.begin("a", &dest).unwrap();
        ledger.finish("a", &dest, "p", &tree, None).unwrap();
        ledger
            .db
            .execute("UPDATE ledger_info SET medium='different device'", [])
            .unwrap();
        drop(ledger);
        assert!(Ledger::open(root.path(), true).unwrap().is_none());
        let writer = Ledger::open(root.path(), false).unwrap().unwrap();
        assert!(writer.load("a", "p", &dest).unwrap().is_none());
        writer
            .db
            .pragma_update(None, "user_version", VERSION + 1)
            .unwrap();
        drop(writer);
        assert!(Ledger::open(root.path(), false).is_err());
        let path = root.path().join("Config").join(NAME);
        let db = Connection::open(path).unwrap();
        assert_eq!(
            db.query_one("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            VERSION + 1
        );
    }

    #[test]
    fn corrupt_header_is_preserved_on_writer_rebuild() {
        let (root, dest, ledger, _tree) = fixture();
        drop(ledger);
        let dir = root.path().join("Config");
        let invalid = b"damaged database header";
        fs::write(dir.join(NAME), invalid).unwrap();
        assert!(Ledger::open(root.path(), true).is_err());
        assert_eq!(fs::read(dir.join(NAME)).unwrap(), invalid);
        let writer = Ledger::open(root.path(), false).unwrap().unwrap();
        assert!(writer.load("a", "p", &dest).unwrap().is_none());
        assert!(fs::read_dir(dir).unwrap().flatten().any(|f| f
            .file_name()
            .to_string_lossy()
            .starts_with(&format!("{NAME}.damaged-"))
            && fs::read(f.path()).unwrap() == invalid));
    }

    #[test]
    fn orphan_journal_blocks_creation_without_removing_recovery_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join(crate::state::CONFIG_DIR);
        fs::create_dir(&config).unwrap();
        let journal = config.join(format!("{NAME}-journal"));
        fs::write(&journal, b"original").unwrap();
        assert!(Ledger::open(temp.path(), false).is_err());
        assert!(!config.join(NAME).exists());
        assert_eq!(fs::read(journal).unwrap(), b"original");
    }
}
