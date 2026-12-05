//! Shared backup and status decisions for payloads covered by the destination lock.
use crate::backup::{resolved_path, CopyStats};
use crate::catalog::Catalog;
use crate::copy_engine::{copy_additive, destination_key, timed, CopyJob, CopyMetrics};
use crate::ledger::Ledger;
use crate::sync::{self, ConfirmSync, Entry, FolderSync, SyncOutcome, Tree};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct Observation {
    pub tree: Arc<Tree>,
    pub token: Option<String>,
    pub delta: Option<(String, HashSet<PathBuf>)>,
}

pub(crate) struct Payload<'a> {
    pub id: String,
    pub policy: String,
    pub source: &'a Path,
    pub destination: &'a Path,
    pub explicit: Option<HashMap<PathBuf, PathBuf>>,
    pub mirror: bool,
    pub previous_scope: Option<&'a str>,
    pub revision: Option<&'a str>,
    pub name: &'a str,
}

// Only include observations whose identity can be bound to this source. Directory handles
// also distinguish a replacement source mounted at the same path after a disconnect.
fn source_identity(path: &Path, hash: &mut Sha256) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        };
        let file = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let Some((volume, id)) = crate::content_cache::file_identity(&file) else {
            return Ok(false);
        };
        let Some(name) = crate::content_cache::volume_path(&file) else {
            return Ok(false);
        };
        for unit in name {
            hash.update(unit.to_le_bytes());
        }
        hash.update(volume.to_le_bytes());
        hash.update(id.to_le_bytes());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path)?;
        hash.update(m.dev().to_le_bytes());
        hash.update(m.ino().to_le_bytes());
    }
    Ok(true)
}

fn regular_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !sync::is_link(&meta) => Ok(true),
        Ok(_) => Err(format!(
            "保存先に通常のフォルダを指定してください: {}",
            path.display()
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

struct Plan {
    observed: Observation,
    policy: String,
    // Some(false) can skip, Some(true) must copy, absent requires a physical comparison.
    decisions: BTreeMap<PathBuf, bool>,
    same_tree: bool,
    same_token: bool,
    strict: bool,
    ledger_read: Duration,
    root_exists: bool,
    scope: String,
    confirmed: bool,
}

impl Plan {
    fn unchanged(&self) -> bool {
        !self.strict
            && self.root_exists
            && self.confirmed
            && self.same_tree
            && self.decisions.len() == self.observed.tree.len()
            && self.decisions.values().all(|&copy| !copy)
    }
}

impl Payload<'_> {
    fn policy_key(&self) -> Result<(String, bool), String> {
        let mut hash = Sha256::new();
        hash.update(self.policy.as_bytes());
        hash.update([0]);
        let root = resolved_path(self.destination).map_err(|e| e.to_string())?;
        hash.update(root.as_os_str().as_encoded_bytes());
        let mut bound = true;
        if let Some(paths) = &self.explicit {
            for (output, path) in paths.iter().collect::<BTreeMap<_, _>>() {
                hash.update([0]);
                hash.update(output.as_os_str().as_encoded_bytes());
                bound &= source_identity(path, &mut hash)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
        } else {
            bound = source_identity(self.source, &mut hash)
                .map_err(|e| format!("{}: {e}", self.source.display()))?;
        }
        Ok((format!("{:x}", hash.finalize()), bound))
    }

    fn plan(
        &self,
        ledger: Option<&Ledger>,
        strict: bool,
        force_verify: bool,
        observe: impl FnOnce() -> Result<Observation, String>,
        metrics: &mut CopyMetrics,
    ) -> Result<Plan, String> {
        let (policy, bound) = self.policy_key()?;
        let observed = timed(&mut metrics.discovery, observe)?;
        let root_exists = regular_directory(self.destination)?;
        let scope = if self.mirror {
            sync::folder_scope(self.source, self.destination, self.revision)?
        } else {
            String::new()
        };
        let confirmed = !self.mirror || self.previous_scope == Some(scope.as_str());
        let mut ledger_read = Duration::ZERO;
        let baseline = match ledger.filter(|_| root_exists && bound) {
            Some(ledger) => timed(&mut ledger_read, || {
                ledger.load(&self.id, &policy, self.destination)
            })?,
            None => None,
        };
        let mut names = HashSet::new();
        let mut decisions = BTreeMap::new();
        for (path, entry) in observed.tree.iter() {
            let valid = path.components().all(|part| match part {
                Component::Normal(name) => {
                    name.to_str().is_some_and(crate::ledger::valid_component)
                }
                _ => false,
            });
            if !valid || path.as_os_str().is_empty() || !names.insert(destination_key(path)) {
                return Err(format!("無効または重複する保存名です: {}", path.display()));
            }
            let Some((saved, token)) = &baseline else {
                continue;
            };
            if strict || !confirmed {
                continue;
            }
            match (saved.get(path), entry) {
                (Some(Entry::Directory), Entry::Directory) => {
                    decisions.insert(path.clone(), false);
                }
                (
                    Some(Entry::File {
                        size,
                        modified,
                        git_dirty: was_dirty,
                    }),
                    Entry::File {
                        size: current,
                        modified: time,
                        git_dirty,
                    },
                ) if size == current && modified == time => {
                    let continuous = token == &observed.token
                        || observed.delta.as_ref().is_some_and(|(base, paths)| {
                            token.as_ref() == Some(base) && !paths.contains(path)
                        });
                    if continuous && !force_verify && !git_dirty && !was_dirty {
                        decisions.insert(path.clone(), false);
                    }
                }
                _ => {
                    decisions.insert(path.clone(), true);
                }
            }
        }
        let same_tree = baseline
            .as_ref()
            .is_some_and(|(tree, _)| tree == observed.tree.as_ref());
        let same_token = baseline
            .as_ref()
            .is_some_and(|(_, token)| token == &observed.token);
        Ok(Plan {
            observed,
            policy,
            decisions,
            same_tree,
            same_token,
            root_exists,
            scope,
            confirmed,
            strict,
            ledger_read,
        })
    }

    fn input(&self, path: &Path) -> Result<PathBuf, String> {
        match &self.explicit {
            Some(inputs) => inputs
                .get(path)
                .cloned()
                .ok_or_else(|| format!("保存元の対応がありません: {}", path.display())),
            None => Ok(self.source.join(path)),
        }
    }

    fn check_parents(&self, path: &Path) -> Result<(), String> {
        let mut parent = self.destination.to_owned();
        if let Some(dirs) = path.parent() {
            for part in dirs.components() {
                parent.push(part);
                regular_directory(&parent)?;
            }
        }
        Ok(())
    }

    fn physical_entry(&self, path: &Path) -> Result<(Option<Entry>, bool), String> {
        self.check_parents(path)?;
        let output = self.destination.join(path);
        let entry = match fs::symlink_metadata(&output) {
            Ok(m) if !sync::is_link(&m) && m.is_file() => {
                Entry::file(&m, false).map_err(|e| e.to_string())?
            }
            Ok(m) if !sync::is_link(&m) && m.is_dir() => Entry::Directory,
            Ok(_) => {
                return Err(format!(
                    "保存先にリンクまたは特殊ファイルがあります: {}",
                    output.display()
                ))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((None, false)),
            Err(e) => return Err(format!("{}: {e}", output.display())),
        };
        #[cfg(windows)]
        let rename = {
            let actual = output.canonicalize().map_err(|e| e.to_string())?;
            let actual = actual.file_name().ok_or("保存名がありません。")?;
            let requested = path.file_name().unwrap();
            if destination_key(Path::new(actual)) != destination_key(Path::new(requested)) {
                return Err(format!(
                    "保存先が別の項目の短い名前と重なっています: {}",
                    output.display()
                ));
            }
            actual != requested
        };
        #[cfg(not(windows))]
        let rename = false;
        Ok((Some(entry), rename))
    }

    fn file_differs(
        &self,
        path: &Path,
        wanted: &Entry,
        saved: Option<&Entry>,
        catalog: Option<&Catalog>,
    ) -> Result<bool, String> {
        wanted
            .needs_copy(
                saved,
                &self.input(path)?,
                &self.destination.join(path),
                true,
                true,
                catalog,
            )
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    pub(crate) fn needs_backup(
        &self,
        catalog: &Catalog,
        strict: bool,
        force_verify: bool,
        observe: impl Fn() -> Result<Observation, String>,
    ) -> bool {
        let inspect = || -> Result<bool, String> {
            let plan = self.plan(
                catalog.ledger(),
                strict,
                force_verify,
                observe,
                &mut CopyMetrics::default(),
            )?;
            crate::catalog::check_status(Some(catalog)).map_err(|e| e.to_string())?;
            if plan.unchanged() {
                return Ok(false);
            }
            if !plan.root_exists || !plan.confirmed {
                return Ok(true);
            }
            let disk = if self.mirror {
                let disk = sync::destination_tree_for_status(self.destination, Some(catalog))?;
                if disk.keys().ne(plan.observed.tree.keys()) {
                    return Ok(true);
                }
                Some(disk)
            } else {
                None
            };
            for (path, wanted) in plan.observed.tree.iter() {
                crate::catalog::check_status(Some(catalog)).map_err(|e| e.to_string())?;
                match plan.decisions.get(path) {
                    Some(true) => return Ok(true),
                    Some(false) => continue,
                    None => {}
                }
                let physical;
                let saved = if let Some(tree) = &disk {
                    tree.get(path)
                } else {
                    physical = self.physical_entry(path)?;
                    if physical.1 {
                        return Ok(true);
                    }
                    physical.0.as_ref()
                };
                if self.file_differs(path, wanted, saved, Some(catalog))? {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        inspect().unwrap_or(true)
    }

    pub(crate) fn run(
        &self,
        ledger: &Ledger,
        catalog: &Catalog,
        strict: bool,
        force_verify: bool,
        observe: impl Fn() -> Result<Observation, String> + Sync,
        confirm: &ConfirmSync<'_>,
        metrics: &mut CopyMetrics,
        validate_write: impl FnOnce() -> Result<(), String>,
        mut report: impl FnMut(&str, &CopyStats),
    ) -> Result<SyncOutcome, String> {
        report("保存元を確認中...", &CopyStats::default());
        let start = std::time::Instant::now();
        let discovery_before = metrics.discovery;
        let plan = self.plan(Some(ledger), strict, force_verify, &observe, metrics)?;
        metrics.ledger_read += plan.ledger_read;
        metrics.comparison += start
            .elapsed()
            .saturating_sub(metrics.discovery - discovery_before + plan.ledger_read);
        if plan.unchanged() {
            if !plan.same_token {
                timed(&mut metrics.ledger_write, || {
                    ledger.advance(&self.id, &plan.policy, plan.observed.token.as_deref())
                })?;
            }
            let count = plan
                .observed
                .tree
                .values()
                .filter(|e| matches!(e, Entry::File { .. }))
                .count();
            let stats = CopyStats {
                checked: count,
                skipped: count,
                ..Default::default()
            };
            report("台帳で差分確認済み", &stats);
            return Ok(SyncOutcome {
                scope: plan.scope,
                stats,
                changed: false,
                retired: 0,
                retirement_path: None,
            });
        }

        validate_write()?;
        // A new folder is staged beside its destination and installed with no-replace semantics.
        let fresh_tree = !plan.root_exists && self.explicit.is_none();
        let additive = if self.mirror || fresh_tree {
            None
        } else {
            self.additive(ledger, catalog, &plan, metrics, &mut report)?
        };
        let outcome = if let Some(outcome) = additive {
            outcome
        } else {
            let folder = FolderSync {
                new_only: fresh_tree && !self.mirror,
                catalog: Some(catalog),
                name: self.name,
                source: self.source,
                destination: self.destination,
                managed_destination: true,
                previous_scope: self.previous_scope,
                revision: self.revision,
                compare_contents: true,
                verify_matching: true,
                journal: None,
                confirm,
            };
            let source = sync::PlannedSource {
                tree: &plan.observed.tree,
                decisions: &plan.decisions,
                inputs: self.explicit.as_ref(),
                preserve_extras: !self.mirror,
            };
            folder.run_planned(
                || Ok((*observe()?.tree).clone()),
                Some(source),
                || ledger.begin(&self.id, self.destination),
                metrics,
                &mut report,
            )?
        };
        if self.policy_key()?.0 != plan.policy {
            return Err("保存元または保存先が変更されました。再実行してください。".into());
        }
        if outcome.changed || !plan.same_tree {
            timed(&mut metrics.ledger_write, || {
                ledger.finish(
                    &self.id,
                    self.destination,
                    &plan.policy,
                    &plan.observed.tree,
                    plan.observed.token.as_deref(),
                )
            })?;
        } else if !plan.same_token {
            timed(&mut metrics.ledger_write, || {
                ledger.advance(&self.id, &plan.policy, plan.observed.token.as_deref())
            })?;
        }
        Ok(outcome)
    }

    fn additive(
        &self,
        ledger: &Ledger,
        catalog: &Catalog,
        plan: &Plan,
        metrics: &mut CopyMetrics,
        report: &mut impl FnMut(&str, &CopyStats),
    ) -> Result<Option<SyncOutcome>, String> {
        let mut stats = CopyStats::default();
        let mut directories = Vec::new();
        let mut jobs = Vec::new();
        if let Some(explicit) = &self.explicit {
            let mut inputs = BTreeSet::new();
            for path in explicit.values() {
                inputs.insert(destination_key(
                    &path.canonicalize().map_err(|e| e.to_string())?,
                ));
            }
            for name in explicit.keys() {
                let output = self.destination.join(name);
                let key = destination_key(&resolved_path(&output).map_err(|e| e.to_string())?);
                if inputs
                    .range::<PathBuf, _>(&key..)
                    .next()
                    .is_some_and(|source| source.starts_with(&key))
                {
                    return Err(format!(
                        "コピー元と保存先が重なっています: {}",
                        output.display()
                    ));
                }
            }
        }
        report(sync::COMPARING, &stats);
        let mut next_report = 50;
        let needs_retirement = timed(&mut metrics.comparison, || -> Result<bool, String> {
            for (relative, wanted) in plan.observed.tree.iter() {
                if stats.checked == next_report {
                    report(sync::COMPARING, &stats);
                    next_report += 50;
                }
                let output = self.destination.join(relative);
                let is_file = matches!(wanted, Entry::File { .. });
                stats.checked += usize::from(is_file);
                if plan.decisions.get(relative) == Some(&false) {
                    stats.skipped += usize::from(is_file);
                    continue;
                }
                let (physical, rename) = self.physical_entry(relative)?;
                if rename {
                    return Ok(true);
                }
                match wanted {
                    Entry::Directory => match physical {
                        Some(Entry::Directory) => {}
                        None => directories.push(output),
                        _ => return Ok(true),
                    },
                    Entry::File { size, modified, .. } => {
                        if matches!(physical, Some(Entry::Directory)) {
                            return Ok(true);
                        }
                        if plan.decisions.get(relative) == Some(&true)
                            || self.file_differs(relative, wanted, physical.as_ref(), None)?
                        {
                            jobs.push(
                                CopyJob::new(self.input(relative)?, output, *size, *modified)
                                    .with_flush(true),
                            );
                        } else {
                            stats.skipped += 1;
                        }
                    }
                }
            }
            Ok(false)
        })?;
        if needs_retirement {
            return Ok(None);
        }
        report(sync::COMPARING, &stats);
        let changed = !plan.root_exists || !directories.is_empty() || !jobs.is_empty();
        if changed {
            timed(&mut metrics.ledger_write, || {
                ledger.begin(&self.id, self.destination)
            })?;
        }
        if !plan.root_exists {
            fs::create_dir_all(self.destination).map_err(|e| e.to_string())?;
        }
        for path in directories {
            fs::create_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        copy_additive(
            self.source,
            self.destination,
            jobs,
            Some(catalog),
            &mut stats,
            metrics,
            |stats| report("差分ファイルを保存中...", stats),
        )?;
        Ok(Some(SyncOutcome {
            scope: String::new(),
            stats,
            changed,
            retired: 0,
            retirement_path: None,
        }))
    }
}
