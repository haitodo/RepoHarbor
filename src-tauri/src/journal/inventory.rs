use super::{ntfs, Cache, Child, Identity, View};
use crate::sync::{Entry, Tree};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Serialize, Deserialize)]
struct Listing {
    id: u64,
    children: Vec<Child>,
}
#[derive(Serialize, Deserialize)]
struct DiskIndex {
    identity: Identity,
    policy: String,
    cursor: i64,
    token: String,
    dirs: BTreeMap<PathBuf, Listing>,
}

pub(super) struct Index {
    disk: DiskIndex,
    dir_ids: HashMap<u64, PathBuf>,
    // Include all in-scope hard links, even when the journal names an external parent.
    parents: HashMap<u64, Vec<u64>>,
    view: View,
}

#[derive(Default)]
struct Changes {
    directories: HashSet<PathBuf>,
    ids: HashSet<u64>,
}

// A restart only needs membership, the root identity and a continuous USN range.
// Load names, timestamps and parent relationships on the first relevant change.
#[derive(Serialize, Deserialize)]
pub(super) struct Checkpoint {
    identity: Identity,
    policy: String,
    token: String,
    cursor: i64,
    members: Vec<u64>,
}

pub(super) enum StoredIndex {
    Full(Index),
    Resume(Checkpoint),
}

impl StoredIndex {
    fn cursor(&self) -> i64 {
        match self {
            Self::Full(i) => i.disk.cursor,
            Self::Resume(c) => c.cursor,
        }
    }

    fn unchanged(&mut self, volume: &ntfs::Volume, policy: &str, token: &str) -> io::Result<bool> {
        let (identity, rules, version, cursor) = match self {
            Self::Full(i) => (
                &i.disk.identity,
                &i.disk.policy,
                &i.disk.token,
                i.disk.cursor,
            ),
            Self::Resume(c) => (&c.identity, &c.policy, &c.token, c.cursor),
        };
        if identity != &volume.identity || rules != policy || version != token {
            return Ok(false);
        }
        let contains = |id: u64| match &*self {
            Self::Full(i) => i.dir_ids.contains_key(&id) || i.parents.contains_key(&id),
            Self::Resume(c) => c.members.binary_search(&id).is_ok(),
        };
        let mut changed = false;
        volume.replay(cursor, |id, parent, _| {
            changed |= contains(id) || contains(parent)
        })?;
        if !changed {
            match self {
                Self::Full(i) => i.disk.cursor = volume.end,
                Self::Resume(c) => c.cursor = volume.end,
            }
        }
        Ok(!changed)
    }
}

fn load_checked<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let data = std::fs::read(path).ok()?;
    let (digest, body) = data.split_at_checked(64)?;
    if format!("{:x}", Sha256::digest(body)).as_bytes() != digest {
        return None;
    }
    serde_json::from_slice(body).ok()
}

fn save_checked(path: &Path, value: &impl Serialize) {
    if let Ok(body) = serde_json::to_string(value) {
        let digest = Sha256::digest(body.as_bytes());
        let _ = crate::config::write_atomic(path, &format!("{digest:x}{body}"));
    }
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

impl Child {
    fn file_entry(&self) -> io::Result<Entry> {
        const EPOCH: u64 = 116444736000000000;
        let ticks = self.modified.abs_diff(EPOCH);
        let time = Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100);
        let modified = if self.modified >= EPOCH {
            UNIX_EPOCH.checked_add(time)
        } else {
            UNIX_EPOCH.checked_sub(time)
        }
        .ok_or_else(invalid)?;
        Ok(Entry::File {
            size: self.size,
            modified,
            git_dirty: false,
        })
    }
}

impl Index {
    fn materialize(
        disk: DiskIndex,
        git_dirs: bool,
        delta: Option<(String, Arc<HashSet<PathBuf>>)>,
    ) -> io::Result<Self> {
        let mut tree = Tree::new();
        let mut dir_ids = HashMap::new();
        let mut parents = HashMap::<u64, Vec<u64>>::new();
        for (path, listing) in &disk.dirs {
            if dir_ids.insert(listing.id, path.clone()).is_some() {
                return Err(invalid());
            }
            for c in &listing.children {
                let child = path.join(&c.name);
                if c.dir {
                    if !git_dirs {
                        tree.insert(child, Entry::Directory);
                    }
                } else {
                    parents.entry(c.id).or_default().push(listing.id);
                    if git_dirs {
                        for parent in child
                            .ancestors()
                            .skip(1)
                            .take_while(|p| !p.as_os_str().is_empty())
                        {
                            tree.insert(parent.to_owned(), Entry::Directory);
                        }
                    }
                    tree.insert(child, c.file_entry()?);
                }
            }
        }
        let view = View {
            tree: Arc::new(tree),
            token: disk.token.clone(),
            delta,
        };
        Ok(Self {
            disk,
            dir_ids,
            parents,
            view,
        })
    }

    fn dirty(&self, volume: &ntfs::Volume) -> io::Result<Changes> {
        if volume.identity != self.disk.identity {
            return Err(invalid());
        }
        let mut changes = Changes::default();
        let mut topology = false;
        volume.replay(self.disk.cursor, |id, parent, _reason| {
            if self.dir_ids.contains_key(&id) {
                topology = true;
            }
            if let Some(p) = self.dir_ids.get(&parent) {
                changes.directories.insert(p.clone());
                changes.ids.insert(id);
            }
            if let Some(links) = self.parents.get(&id) {
                changes.ids.insert(id);
                for link in links {
                    changes.directories.insert(self.dir_ids[link].clone());
                }
            }
        })?;
        if topology {
            Err(invalid())
        } else {
            Ok(changes)
        }
    }

    fn scan(
        root: &Path,
        volume: &ntfs::Volume,
        policy: &str,
        git_dirs: bool,
        access: ntfs::FileAccess,
        include: &impl Fn(&Path, bool) -> bool,
    ) -> io::Result<Self> {
        let mut pending = vec![(PathBuf::new(), volume.identity.root)];
        let mut dirs = BTreeMap::new();
        while let Some((path, id)) = pending.pop() {
            let children = ntfs::children(root, &path, id, access, include, |_, _| None)?;
            pending.extend(
                children
                    .iter()
                    .filter(|c| c.dir)
                    .map(|c| (path.join(&c.name), c.id)),
            );
            dirs.insert(path, Listing { id, children });
        }
        Self::materialize(
            DiskIndex {
                identity: volume.identity.clone(),
                policy: policy.to_owned(),
                cursor: volume.end,
                token: uuid::Uuid::new_v4().to_string(),
                dirs,
            },
            git_dirs,
            None,
        )
    }

    fn update(
        mut self,
        root: &Path,
        volume: &ntfs::Volume,
        git_dirs: bool,
        access: ntfs::FileAccess,
        include: &impl Fn(&Path, bool) -> bool,
    ) -> io::Result<(Self, bool)> {
        let dirty = self.dirty(volume)?;
        self.disk.cursor = volume.end;
        if dirty.directories.is_empty() {
            return Ok((self, false));
        }
        let mut changed = HashSet::new();
        let mut same_members = true;
        let mut file_updates = Vec::new();
        for path in &dirty.directories {
            let listing = self.disk.dirs.get_mut(path).ok_or_else(invalid)?;
            let mut previous: HashMap<_, _> = listing
                .children
                .iter()
                .map(|c| (c.name.as_str(), c))
                .collect();
            let children = ntfs::children(root, path, listing.id, access, include, |name, id| {
                // dirty() includes changes through every known hard link. observe()
                // replays again before publishing, including events during this read.
                previous
                    .get(name)
                    .filter(|c| !c.dir && c.id == id && !dirty.ids.contains(&id))
                    .map(|c| (c.size, c.modified))
            })?;
            let dirs = |children: &[Child]| {
                children
                    .iter()
                    .filter(|c| c.dir)
                    .map(|c| (c.id, c.name.clone()))
                    .collect::<HashSet<_>>()
            };
            if dirs(&children) != dirs(&listing.children) {
                return Err(invalid());
            }
            // Keep both names of a rename and every in-scope hard link. Also
            // include metadata differences found by the stable directory read.
            for child in &children {
                let old = previous.remove(child.name.as_str());
                if dirty.ids.contains(&child.id) || old != Some(child) {
                    let child_path = path.join(&child.name);
                    if old.is_none_or(|c| c.id != child.id || c.dir != child.dir) {
                        same_members = false;
                    } else if same_members && !child.dir && old != Some(child) {
                        file_updates.push((child_path.clone(), child.file_entry()?));
                    }
                    changed.insert(child_path);
                }
            }
            same_members &= previous.is_empty();
            changed.extend(previous.into_keys().map(|name| path.join(name)));
            listing.children = children;
        }
        // An event for an excluded sibling makes its parent dirty but leaves the
        // selected inventory intact. Preserve the proof held by existing readers.
        if changed.is_empty() {
            return Ok((self, false));
        }
        let previous = std::mem::replace(&mut self.disk.token, uuid::Uuid::new_v4().to_string());
        let delta = Some((previous, Arc::new(changed)));
        if !same_members {
            return Ok((Self::materialize(self.disk, git_dirs, delta)?, true));
        }
        // Same paths and IDs: directory and hard-link indexes are still exact.
        // A caller holding the previous view must keep its pre-copy snapshot.
        if !file_updates.is_empty() {
            Arc::make_mut(&mut self.view.tree).extend(file_updates);
        }
        self.view.token.clone_from(&self.disk.token);
        self.view.delta = delta;
        Ok((self, true))
    }

    fn load(path: &Path, git_dirs: bool) -> Option<Self> {
        Self::materialize(load_checked(path)?, git_dirs, None).ok()
    }
    fn save(&self, path: &Path) {
        save_checked(path, &self.disk);
        self.save_checkpoint(&path.with_extension("resume"));
    }

    fn save_checkpoint(&self, path: &Path) {
        let mut members: Vec<_> = self
            .dir_ids
            .keys()
            .chain(self.parents.keys())
            .copied()
            .collect();
        members.sort_unstable();
        save_checked(
            path,
            &Checkpoint {
                identity: self.disk.identity.clone(),
                policy: self.disk.policy.clone(),
                token: self.disk.token.clone(),
                cursor: self.disk.cursor,
                members,
            },
        );
    }
}

impl Cache {
    pub(super) fn unchanged_at(&self, root: &Path, key: &str, policy: &str, token: &str) -> bool {
        let Some(volume) = ntfs::Volume::open(root).ok() else {
            return false;
        };
        let Ok(mut roots) = self.roots.lock() else {
            return false;
        };
        let index = match roots.entry(key.to_owned()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let path = self.dir.join(format!("root-{key}.resume"));
                let Some(checkpoint) = load_checked(&path) else {
                    return false;
                };
                e.insert(StoredIndex::Resume(checkpoint))
            }
        };
        let previous = index.cursor();
        let clean = index.unchanged(&volume, policy, token).unwrap_or(false);
        // Periodically persist progress through unrelated volume traffic so that a
        // busy volume does not force a reindex at the next application restart.
        if clean && (previous >> 22) != (volume.end >> 22) {
            let path = self.dir.join(format!("root-{key}.resume"));
            match index {
                StoredIndex::Full(i) => i.save_checkpoint(&path),
                StoredIndex::Resume(c) => save_checked(&path, c),
            }
        }
        clean
    }

    pub(super) fn observe(
        &self,
        root: &Path,
        key: &str,
        policy: &str,
        git_dirs: bool,
        access: ntfs::FileAccess,
        include: &impl Fn(&Path, bool) -> bool,
    ) -> Option<View> {
        #[cfg(test)]
        let start = std::time::Instant::now();
        let volume = ntfs::Volume::open(root).ok()?;
        let path = self.dir.join(format!("root-{key}.json"));
        let mut roots = self.roots.lock().ok()?;
        let prev = match roots.remove(key) {
            Some(StoredIndex::Full(index)) => Some(index),
            state => Index::load(&path, git_dirs).map(|mut i| {
                if let Some(StoredIndex::Resume(c)) = state {
                    if c.token == i.disk.token && c.identity == i.disk.identity {
                        i.disk.cursor = i.disk.cursor.max(c.cursor);
                    }
                }
                i
            }),
        }
        .filter(|index| index.disk.policy == policy);
        let (mut index, rebuilt) =
            match prev.and_then(|i| i.update(root, &volume, git_dirs, access, include).ok()) {
                Some(pair) => pair,
                None => (
                    Index::scan(root, &volume, policy, git_dirs, access, include).ok()?,
                    true,
                ),
            };
        if rebuilt {
            // Anchor before enumeration and reject changes that raced any directory read.
            let end = ntfs::Volume::open(root).ok()?;
            if !index.dirty(&end).ok()?.directories.is_empty() {
                return None;
            }
            index.disk.cursor = end.end;
            index.save(&path);
        }
        let view = View {
            tree: index.view.tree.clone(),
            token: index.view.token.clone(),
            delta: index.view.delta.clone(),
        };
        roots.insert(key.to_owned(), StoredIndex::Full(index));
        #[cfg(test)]
        super::INDEX_TIME.set(super::INDEX_TIME.get() + start.elapsed());
        Some(view)
    }
}
