//! NTFS directory inventories. A cursor belongs to one journal, volume and root file ID.
//! Cache failures are always a request to use the ordinary filesystem walk.
use crate::sync::Tree;
use serde::{Deserialize, Serialize};
#[cfg(windows)]
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

#[cfg(windows)]
mod inventory;
#[cfg(windows)]
mod ntfs;

#[cfg(all(windows, test))]
thread_local! {
    static INDEX_TIME: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
    static INDEX_FILE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(windows, test))]
pub(crate) fn take_index_metrics() -> (std::time::Duration, usize) {
    (INDEX_TIME.take(), INDEX_FILE_CHECKS.take())
}

static APP_CACHE: OnceLock<Cache> = OnceLock::new();
pub fn initialize(dir: PathBuf) {
    let _ = APP_CACHE.set(Cache::new(dir));
}
pub fn active() -> Option<&'static Cache> {
    if cfg!(windows) {
        APP_CACHE.get()
    } else {
        None
    }
}

#[cfg(windows)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    guid: String,
    serial: u32,
    root: u64,
    journal: u64,
}
#[cfg(windows)]
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Child {
    name: String,
    id: u64,
    dir: bool,
    size: u64,
    modified: u64,
}

pub struct Cache {
    dir: PathBuf,
    #[cfg(windows)]
    roots: std::sync::Mutex<std::collections::HashMap<String, inventory::StoredIndex>>,
}

pub struct View {
    pub tree: Arc<Tree>,
    pub(crate) token: String,
    // Relative entries changed since the preceding version, including all hard links.
    pub(crate) delta: Option<(String, Arc<HashSet<PathBuf>>)>,
}

pub(crate) enum SourceIndex {
    Verified(View),
    Unavailable,
    // The volume has a journal but the scan could not prove a stable snapshot.
    Uncertain,
}

#[cfg(windows)]
fn cache_key(path: &Path, kind: &str) -> String {
    let mut h = Sha256::new();
    h.update(path.as_os_str().as_encoded_bytes());
    h.update([0]);
    h.update(kind);
    format!("{:x}", h.finalize())
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Version {
    source: Option<String>,
    destination: Option<String>,
    files: usize,
}

pub struct Pair {
    pub source: Option<View>,
    pub destination: Option<View>,
    record: PathBuf,
    prior: Option<Version>,
    resumed: Option<usize>,
    unstable: bool,
    #[cfg(windows)]
    destination_key: String,
}

impl Pair {
    pub fn unchanged(&self) -> Option<usize> {
        if self.resumed.is_some() {
            return self.resumed;
        }
        let prior = self.prior.as_ref()?;
        (self.source.as_ref()?.token == prior.source.as_deref()?
            && self.destination.as_ref()?.token == prior.destination.as_deref()?)
        .then_some(prior.files)
    }

    // A journalled edit can preserve length and mtime. Verify those files by reading bytes.
    pub fn verify(&self, path: &Path) -> bool {
        if self.unstable {
            return true;
        }
        let changed = |view: Option<&View>, previous: Option<&str>| {
            let Some(view) = view else {
                return previous.is_some();
            };
            if previous == Some(&view.token) {
                return false;
            }
            if let Some((base, entries)) = &view.delta {
                if previous == Some(base) {
                    return entries.contains(path);
                }
            }
            true
        };
        changed(
            self.source.as_ref(),
            self.prior.as_ref().and_then(|p| p.source.as_deref()),
        ) || changed(
            self.destination.as_ref(),
            self.prior.as_ref().and_then(|p| p.destination.as_deref()),
        )
    }

    pub fn previously_verified(&self) -> bool {
        self.prior.is_some()
    }

    /// Both inventories still prove the result of the last successful comparison
    /// for this entry, even for whole-second timestamps.
    pub fn verified_entry(&self, path: &Path) -> bool {
        self.source.is_some()
            && self.destination.is_some()
            && self
                .prior
                .as_ref()
                .is_some_and(|v| v.source.is_some() && v.destination.is_some())
            && !self.verify(path)
    }

    pub fn tracked_sides_unchanged(&self) -> bool {
        !self.unstable
            && self.prior.as_ref().is_some_and(|p| {
                self.source.as_ref().map(|v| &v.token) == p.source.as_ref()
                    && self.destination.as_ref().map(|v| &v.token) == p.destination.as_ref()
            })
    }

    pub fn confirm(&self, files: usize) {
        self.save_version(Version {
            source: self.source.as_ref().map(|v| v.token.clone()),
            destination: self.destination.as_ref().map(|v| v.token.clone()),
            files,
        });
    }

    // Called only after a successful publication under the common-root lock.
    // Keep the pre-copy source token so a source edit during staging is replayed.
    // Only advance the destination token if its fresh inventory matches the plan.
    pub fn confirm_publication(&self, cache: &Cache, dest: &Path, mirror: bool, files: usize) {
        #[cfg(not(windows))]
        let _ = (cache, dest, mirror, files);
        #[cfg(windows)]
        if let Some(source) = self.source.as_ref().filter(|_| !self.unstable) {
            let Some(saved) = cache.observe(
                dest,
                &self.destination_key,
                "",
                false,
                ntfs::FileAccess::PublishedUnderLock,
                &|_, _| true,
            ) else {
                return;
            };
            if mirror && source.tree.len() != saved.tree.len() {
                return;
            }
            let mut count = 0;
            for (path, entry) in source.tree.iter() {
                if saved.tree.get(path) != Some(entry) {
                    return;
                }
                count += usize::from(matches!(entry, crate::sync::Entry::File { .. }));
            }
            if count == files {
                self.save_version(Version {
                    source: Some(source.token.clone()),
                    destination: Some(saved.token),
                    files,
                });
            }
        }
    }

    fn save_version(&self, version: Version) {
        // Keep the last proof when a previously journalled side is temporarily unreadable.
        if self.prior.as_ref().is_some_and(|p| {
            (p.source.is_some() && version.source.is_none())
                || (p.destination.is_some() && version.destination.is_none())
        }) {
            return;
        }
        if Some(&version) != self.prior.as_ref() {
            let _ = crate::config::write_atomic(
                &self.record,
                &serde_json::to_string(&version).expect("serializable version"),
            );
        }
    }
}

impl Cache {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            #[cfg(windows)]
            roots: Default::default(),
        }
    }

    pub(crate) fn source(
        &self,
        root: &Path,
        kind: &str,
        policy: &str,
        git_dirs: bool,
        include: impl Fn(&Path, bool) -> bool,
    ) -> SourceIndex {
        #[cfg(not(windows))]
        {
            let _ = (root, kind, policy, git_dirs, include);
            SourceIndex::Unavailable
        }
        #[cfg(windows)]
        {
            let Ok(path) = root.canonicalize() else {
                return SourceIndex::Unavailable;
            };
            let Ok(cache) = crate::backup::resolved_path(&self.dir) else {
                return SourceIndex::Unavailable;
            };
            let includes_cache = cache.strip_prefix(&path).is_ok_and(|relative| {
                relative
                    .ancestors()
                    .take_while(|p| !p.as_os_str().is_empty())
                    .all(|p| include(p, true))
            });
            if path.starts_with(&cache) || includes_cache {
                return SourceIndex::Unavailable;
            }
            match self.observe(
                root,
                &cache_key(&path, kind),
                policy,
                git_dirs,
                ntfs::FileAccess::CheckWriters,
                &include,
            ) {
                Some(view) => SourceIndex::Verified(view),
                None if ntfs::Volume::open(root).is_ok() => SourceIndex::Uncertain,
                None => SourceIndex::Unavailable,
            }
        }
    }

    pub fn pair(
        &self,
        source: &Path,
        dest: &Path,
        policy: &str,
        mirror: bool,
        git_dirs: bool,
        include: impl Fn(&Path, bool) -> bool,
    ) -> Option<Pair> {
        #[cfg(not(windows))]
        {
            let _ = (&self.dir, source, dest, policy, mirror, git_dirs, include);
            None
        }
        #[cfg(windows)]
        {
            let cache_dir = crate::backup::resolved_path(&self.dir).ok()?;
            let source_path = source.canonicalize().ok()?;
            let dest_path = crate::backup::resolved_path(dest).ok()?;
            for root in [&source_path, &dest_path] {
                if cache_dir.starts_with(root) || root.starts_with(&cache_dir) {
                    return None;
                }
            }
            let sk = cache_key(
                &source_path,
                if git_dirs {
                    "git-source"
                } else {
                    "folder-source"
                },
            );
            let dk = cache_key(&dest_path, "destination");
            let record = self.dir.join(format!("pair-{sk}-{dk}-{mirror}.json"));
            let prior: Option<Version> = std::fs::read(&record)
                .ok()
                .and_then(|v| serde_json::from_slice(&v).ok());
            let resumed = prior.as_ref().and_then(|v| {
                let (s, d) = (v.source.as_deref()?, v.destination.as_deref()?);
                (self.unchanged_at(source, &sk, policy, s) && self.unchanged_at(dest, &dk, "", d))
                    .then_some(v.files)
            });
            let (source_view, destination) = if resumed.is_some() {
                (None, None)
            } else {
                (
                    self.observe(
                        source,
                        &sk,
                        policy,
                        git_dirs,
                        ntfs::FileAccess::CheckWriters,
                        &include,
                    ),
                    self.observe(
                        dest,
                        &dk,
                        "",
                        false,
                        ntfs::FileAccess::CheckWriters,
                        &|_, _| true,
                    ),
                )
            };
            let unstable = resumed.is_none()
                && ((source_view.is_none() && ntfs::Volume::open(source).is_ok())
                    || (destination.is_none() && ntfs::Volume::open(dest).is_ok()));
            if prior.is_none() && source_view.is_none() && destination.is_none() && !unstable {
                return None;
            }
            Some(Pair {
                source: source_view,
                destination,
                prior,
                record,
                resumed,
                unstable,
                destination_key: dk,
            })
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    #[ignore = "requires a readable, active NTFS journal"]
    fn replay_real_ntfs_edits_and_restart() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        let dest = temp.path().join("dst");
        for root in [&src, &dest] {
            fs::create_dir_all(root.join("a")).unwrap();
            fs::create_dir_all(root.join("b")).unwrap();
            fs::write(root.join("a/file"), "old").unwrap();
            fs::write(root.join("a/neighbor"), "unchanged").unwrap();
            fs::write(root.join("b/other"), "other").unwrap();
        }
        let vol = ntfs::Volume::open(&src).expect("query journal");
        assert!(vol.replay(vol.first - 1, |_, _, _| {}).is_err());
        assert!(vol.replay(vol.end + 1, |_, _, _| {}).is_err());
        fs::write(temp.path().join("unrelated"), "1").unwrap();
        let end = ntfs::Volume::open(&src).unwrap();
        let mut records = 0;
        end.replay(vol.end, |_, _, _| records += 1)
            .expect("read journal");
        assert!(records > 0);
        let cache_dir = temp.path().join("cache");
        let cache = Cache::new(cache_dir.clone());
        let pair = |cache: &Cache| {
            cache
                .pair(&src, &dest, "rules", true, false, |_, _| true)
                .unwrap()
        };
        pair(&cache).confirm(3);
        fs::write(temp.path().join("unrelated"), "2").unwrap();
        assert_eq!(pair(&cache).unchanged(), Some(3));
        let cache = Cache::new(cache_dir);
        assert_eq!(pair(&cache).unchanged(), Some(3));
        let file = src.join("a/file");
        let mtime = filetime::FileTime::from_last_modification_time(&fs::metadata(&file).unwrap());
        fs::write(&file, "new").unwrap();
        filetime::set_file_mtime(&file, mtime).unwrap();
        let changed = pair(&cache);
        assert!(changed.unchanged().is_none());
        assert!(changed.verify(Path::new("a/file")));
        assert!(!changed.verify(Path::new("a/neighbor")));
        assert!(!changed.verify(Path::new("b/other")));
        changed.confirm(3);
        fs::remove_file(dest.join("b/other")).unwrap();
        let missing = pair(&cache);
        assert!(missing.unchanged().is_none());
        assert!(!missing
            .destination
            .unwrap()
            .tree
            .contains_key(Path::new("b/other")));
    }

    #[test]
    #[ignore = "requires a readable, active NTFS journal"]
    fn incremental_inventory_rechecks_linked_ids_and_preserves_old_views() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let cache = Cache::new(temp.path().join("cache"));
        for parent in ["a", "b"] {
            fs::create_dir_all(root.join(parent)).unwrap();
            fs::write(root.join(parent).join("neighbor"), b"stable").unwrap();
        }
        let file = root.join("a/doc");
        let alias = root.join("b/alias");
        let external = temp.path().join("outside");
        fs::write(&file, b"one").unwrap();
        fs::hard_link(&file, &alias).unwrap();
        fs::hard_link(&file, &external).unwrap();
        let observe = || {
            cache.observe(
                &root,
                "test",
                "",
                false,
                ntfs::FileAccess::CheckWriters,
                &|_, _| true,
            )
        };
        let before = observe().unwrap();
        take_index_metrics();
        fs::write(&external, b"longer").unwrap();
        let updated = observe().unwrap();
        assert_eq!(take_index_metrics().1, 2);
        let (_, names) = updated.delta.as_ref().unwrap();
        for path in ["a/doc", "b/alias"].map(Path::new) {
            assert!(names.contains(path));
            assert!(matches!(
                before.tree[path],
                crate::sync::Entry::File { size: 3, .. }
            ));
            assert!(matches!(
                updated.tree[path],
                crate::sync::Entry::File { size: 6, .. }
            ));
        }
        // A new ID under the old name and a rename of the original ID.
        fs::rename(&file, root.join("a/moved")).unwrap();
        fs::write(&file, b"replacement").unwrap();
        let replaced = observe().unwrap();
        let (_, names) = replaced.delta.as_ref().unwrap();
        assert!(names.contains(Path::new("a/moved")) && names.contains(Path::new("a/doc")));
        assert!(matches!(
            replaced.tree[Path::new("a/doc")],
            crate::sync::Entry::File { size: 11, .. }
        ));
        fs::write(external, b"linked").unwrap();
        let last = observe().unwrap();
        let (_, names) = last.delta.unwrap();
        assert!(names.contains(Path::new("a/moved")) && names.contains(Path::new("b/alias")));
        assert!(!names.contains(Path::new("a/doc")));
    }

    #[test]
    #[ignore = "requires a readable, active NTFS journal"]
    fn ntfs_open_writer_and_damaged_checkpoint() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        let dst = temp.path().join("dst");
        let dir = temp.path().join("cache");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(src.join("file"), b"old").unwrap();
        let cache = Cache::new(dir.clone());
        let pair = |cache: &Cache, policy| {
            cache
                .pair(&src, &dst, policy, false, false, |_, _| true)
                .unwrap()
        };
        let mut writer = fs::OpenOptions::new()
            .write(true)
            .open(src.join("file"))
            .unwrap();
        writer.write_all(b"new").unwrap();
        let partial = pair(&cache, "one");
        assert!(partial.source.is_none());
        assert!(partial.destination.is_some());
        partial.confirm(0);
        let partial = pair(&cache, "one");
        assert!(partial.unchanged().is_none());
        assert!(partial.verify(Path::new("file")));
        drop(writer);
        let full = pair(&cache, "one");
        assert!(full.source.is_some() && full.verify(Path::new("file")));
        full.confirm(0);
        assert_eq!(pair(&cache, "one").unchanged(), Some(0));
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            if entry.file_name().to_string_lossy().starts_with("root-") {
                fs::write(entry.path(), b"truncated").unwrap();
            }
        }
        let restarted = Cache::new(dir);
        let rebuilt = pair(&restarted, "one");
        assert!(rebuilt.unchanged().is_none() && rebuilt.verify(Path::new("file")));
        rebuilt.confirm(0);
        fs::rename(&src, temp.path().join("previous-root")).unwrap();
        fs::create_dir(&src).unwrap();
        let replaced = pair(&restarted, "one");
        assert!(replaced.unchanged().is_none());
        assert!(replaced.source.unwrap().tree.is_empty());

        // A hard link can be modified through a path outside a locked backup.
        let linked = dst.join("linked");
        fs::write(&linked, b"old").unwrap();
        let alias = temp.path().join("outside");
        fs::hard_link(&linked, &alias).unwrap();
        let writer = fs::OpenOptions::new().write(true).open(alias).unwrap();
        let published = || {
            restarted.observe(
                &dst,
                "published",
                "",
                false,
                ntfs::FileAccess::PublishedUnderLock,
                &|_, _| true,
            )
        };
        assert!(published().is_none());
        drop(writer);
        assert!(published().is_some());
    }
}
