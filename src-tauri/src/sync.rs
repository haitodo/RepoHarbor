use crate::backup::{
    compare_timestamps, install_temp_file, resolved_path, ContentCheck, CopyStats,
};
use crate::copy_engine::{
    destination_key, publish_new, stage_jobs, timed, Backend, CopyJob, CopyMetrics, CopySettings,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPreview {
    pub name: String,
    pub destination: String,
    pub items: Vec<String>,
}

pub type ConfirmSync<'a> = dyn Fn(SyncPreview) -> Result<(), String> + 'a;

pub const CANCELLED: &str = "同期をキャンセルしました。";
pub(crate) const COMPARING: &str = "差分検査中...";
pub(crate) const RECHECKING: &str = "保存先を再確認中...";
const PUBLISHING: &str = "差分ファイルを保存中...";

#[derive(Clone, PartialEq, Eq)]
pub enum Entry {
    Directory,
    File {
        size: u64,
        modified: SystemTime,
        git_dirty: bool,
    },
}

pub type Tree = BTreeMap<PathBuf, Entry>;

pub(crate) struct PlannedSource<'a> {
    pub tree: &'a std::sync::Arc<Tree>,
    pub decisions: &'a BTreeMap<PathBuf, bool>,
    pub inputs: Option<&'a HashMap<PathBuf, PathBuf>>,
    pub preserve_extras: bool,
}

impl Entry {
    pub fn file(metadata: &fs::Metadata, git_dirty: bool) -> io::Result<Self> {
        Ok(Self::File {
            size: metadata.len(),
            modified: metadata.modified()?,
            git_dirty,
        })
    }

    pub(crate) fn needs_copy(
        &self,
        saved: Option<&Entry>,
        source: &Path,
        destination: &Path,
        matching_timestamps: bool,
        bypass_cache: bool,
        catalog: Option<&crate::catalog::Catalog>,
    ) -> io::Result<bool> {
        match (self, saved) {
            (Self::Directory, Some(Self::Directory)) => Ok(false),
            (
                Self::File {
                    size,
                    modified,
                    git_dirty,
                },
                Some(Self::File {
                    size: saved_size,
                    modified: saved_time,
                    ..
                }),
            ) => {
                let check = if matching_timestamps || bypass_cache || *git_dirty {
                    ContentCheck::MatchingTimestamps
                } else {
                    ContentCheck::AmbiguousTimestamps
                };
                Ok(size != saved_size
                    || compare_timestamps(
                        source,
                        *modified,
                        destination,
                        *saved_time,
                        check.managed(catalog, bypass_cache),
                    )?)
            }
            _ => Ok(true),
        }
    }
}

pub fn scope(source: &str, destination: &Path, revision: Option<&str>) -> Result<String, String> {
    let path = resolved_path(destination).map_err(|e| e.to_string())?;
    let mut digest = Sha256::new();
    digest.update(source.as_bytes());
    digest.update([0]);
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(revision.unwrap_or_default().as_bytes());
    Ok(format!("{:x}", digest.finalize()))
}

pub fn folder_scope(
    source: &Path,
    destination: &Path,
    revision: Option<&str>,
) -> Result<String, String> {
    let path = source.canonicalize().map_err(|e| e.to_string())?;
    scope(&path.to_string_lossy(), destination, revision)
}

pub fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn check_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => Ok(true),
        Ok(_) => Err(format!(
            "同期先に通常のフォルダを指定してください: {}",
            path.display()
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

pub fn destination_tree(destination: &Path) -> Result<Tree, String> {
    inspect_destination(destination, None, None)
}

pub(crate) fn destination_tree_for_status(
    destination: &Path,
    catalog: Option<&crate::catalog::Catalog>,
) -> Result<Tree, String> {
    inspect_destination(destination, None, catalog)
}

fn inspect_destination(
    destination: &Path,
    selected: Option<&HashMap<PathBuf, (&PathBuf, &Entry)>>,
    catalog: Option<&crate::catalog::Catalog>,
) -> Result<Tree, String> {
    let mut tree = Tree::new();
    if !check_directory(destination)? {
        return Ok(tree);
    }
    let mut walker = WalkDir::new(destination).min_depth(1).into_iter();
    let mut replaced_directory: Option<PathBuf> = None;
    while let Some(entry) = walker.next() {
        crate::catalog::check_status(catalog).map_err(|e| e.to_string())?;
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let relative = path.strip_prefix(destination).map_err(|e| e.to_string())?;
        if let Some(selected) = selected {
            // An additive replacement previews every descendant it would archive.
            // Other unselected subtrees, including other backups, are never walked.
            if !replaced_directory
                .as_ref()
                .is_some_and(|dir| relative.starts_with(dir))
            {
                let Some(&(spelling, wanted)) = selected.get(&destination_key(relative)) else {
                    if entry.file_type().is_dir() {
                        walker.skip_current_dir();
                    }
                    continue;
                };
                if entry.file_type().is_dir()
                    && (relative != spelling || wanted != &Entry::Directory)
                {
                    replaced_directory = Some(relative.to_owned());
                }
            }
        }
        let metadata = entry.metadata().map_err(|e| e.to_string())?;
        if is_link(&metadata) || !(metadata.is_dir() || metadata.is_file()) {
            return Err(format!(
                "同期先にリンクまたは特殊ファイルがあります: {}",
                path.display()
            ));
        }
        let kind = if metadata.is_dir() {
            Entry::Directory
        } else {
            Entry::file(&metadata, false).map_err(|e| e.to_string())?
        };
        tree.insert(relative.to_owned(), kind);
    }
    Ok(tree)
}

fn same_kind(a: &Entry, b: &Entry) -> bool {
    matches!(
        (a, b),
        (Entry::Directory, Entry::Directory) | (Entry::File { .. }, Entry::File { .. })
    )
}

pub fn has_changes(
    tree: &Tree,
    source: &Path,
    destination: &Path,
    catalog: Option<&crate::catalog::Catalog>,
    strict: bool,
) -> Result<bool, String> {
    if !check_directory(destination)? {
        return Ok(true);
    }
    let disk = destination_tree_for_status(destination, catalog)?;
    Ok(tree.len() != disk.len()
        || tree.iter().any(|(path, entry)| {
            crate::catalog::check_status(catalog).is_err()
                || entry
                    .needs_copy(
                        disk.get(path),
                        &source.join(path),
                        &destination.join(path),
                        strict,
                        strict,
                        catalog,
                    )
                    .unwrap_or(true)
        }))
}

pub const RETIRED_FOLDER: &str = ".RepoHarbor-Retired";

pub fn validate_destination(base: &Path, destination: &Path) -> Result<(), String> {
    let relative = destination.strip_prefix(base).map_err(|e| e.to_string())?;
    let canonical_base = base.canonicalize().map_err(|e| e.to_string())?;
    let mut path = base.to_owned();
    for component in relative.components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return Err("同期先のパスが無効です。".into());
        }
        path.push(component);
        if component.as_os_str().eq_ignore_ascii_case(RETIRED_FOLDER)
            || !resolved_path(&path)
                .map_err(|e| e.to_string())?
                .starts_with(&canonical_base)
        {
            return Err(format!(
                "同期先が指定範囲の外を指しています: {}",
                path.display()
            ));
        }
        check_directory(&path)?;
    }
    Ok(())
}

pub fn retirement_parent(destination: &Path) -> Result<PathBuf, String> {
    let parent = destination
        .parent()
        .ok_or("同期先に親フォルダがありません。")?;
    Ok(parent.join(RETIRED_FOLDER))
}

pub fn retirement_folder(destination: &Path) -> Result<tempfile::TempDir, String> {
    let parent = retirement_parent(destination)?;
    if !check_directory(&parent)? {
        fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    }
    let name = destination
        .file_name()
        .ok_or("同期先の名前がありません。")?;
    let prefix = format!("{}-", name.to_string_lossy());
    tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir_in(&parent)
        .map_err(|e| e.to_string())
}

pub struct FolderSync<'a> {
    /// Additive backups may publish an entire new tree, but must never reconcile
    /// with or retire anything in a directory that appeared after planning.
    pub new_only: bool,
    pub catalog: Option<&'a crate::catalog::Catalog>,
    pub name: &'a str,
    pub source: &'a Path,
    pub destination: &'a Path,
    pub managed_destination: bool,
    pub previous_scope: Option<&'a str>,
    pub revision: Option<&'a str>,
    pub compare_contents: bool,
    pub verify_matching: bool,
    pub journal: Option<&'a crate::journal::Pair>,
    pub confirm: &'a ConfirmSync<'a>,
}

pub struct SyncOutcome {
    pub scope: String,
    pub stats: CopyStats,
    pub changed: bool,
    pub retired: usize,
    pub retirement_path: Option<PathBuf>,
}

struct PendingCopy<'a> {
    path: &'a Path,
    staged: PathBuf,
    job: CopyJob,
}

struct StagingDir(Option<tempfile::TempDir>);

impl StagingDir {
    fn path(&self) -> &Path {
        self.0.as_ref().unwrap().path()
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let staging = self.0.take().unwrap();
        let path = staging.path().to_owned();
        if staging.close().is_err() {
            // Copying preserves the source's read-only attributes on Windows.
            let _ = crate::backup::remove_dir_all_safely(&path);
        }
    }
}

impl PendingCopy<'_> {
    fn stage(&self, backend: Backend) -> Result<(), String> {
        // Two names can alias on the destination filesystem. Reserve the name
        // before copying so independent workers never write to the same file.
        fs::File::create_new(&self.staged)
            .map_err(|e| format!("{}: {e}", self.staged.display()))?;
        self.job
            .stage(&self.staged, backend)
            .map_err(|e| format!("{}: {e}", self.job.source.display()))
    }
}

fn unchanged_file_count(source: &Tree, disk: &Tree) -> Option<usize> {
    if source.len() != disk.len() {
        return None;
    }
    let mut count = 0;
    for ((path, entry), (saved_path, saved)) in source.iter().zip(disk) {
        if path != saved_path || entry != saved {
            return None;
        }
        if let Entry::File { modified, .. } = entry {
            // Dirty Git entries differ from their disk entry. Whole-second times
            // require reading the bytes even when both metadata records match.
            if filetime::FileTime::from_system_time(*modified).nanoseconds() == 0 {
                return None;
            }
            count += 1;
        }
    }
    Some(count)
}

impl FolderSync<'_> {
    pub fn run(
        &self,
        read_source: impl Fn() -> Result<Tree, String> + Sync,
        metrics: &mut CopyMetrics,
        report: impl FnMut(&str, &CopyStats),
    ) -> Result<SyncOutcome, String> {
        self.run_planned(read_source, None, || Ok(()), metrics, report)
    }

    /// A decision applies only to a source entry covered by a committed ledger snapshot.
    /// The physical tree still determines retirement, type changes and the first sync preview.
    pub(crate) fn run_planned(
        &self,
        read_source: impl Fn() -> Result<Tree, String> + Sync,
        plan: Option<PlannedSource<'_>>,
        before_write: impl FnOnce() -> Result<(), String>,
        metrics: &mut CopyMetrics,
        mut report: impl FnMut(&str, &CopyStats),
    ) -> Result<SyncOutcome, String> {
        let scope = folder_scope(self.source, self.destination, self.revision)?;
        if !self.new_only {
            let retired_parent = retirement_parent(self.destination)?;
            crate::backup::check_separate_directories(self.source, &retired_parent)
                .map_err(|e| e.to_string())?;
        }
        if self.destination.ancestors().any(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(RETIRED_FOLDER))
        }) {
            return Err("退避先の中を同期することはできません。".into());
        }
        let destination = self.destination;
        let existed = check_directory(self.destination)?;
        if self.new_only && existed {
            return Err("新規バックアップ先がすでに存在します。再実行してください。".into());
        }
        let preserve_extras = plan.as_ref().is_some_and(|p| p.preserve_extras);
        let needs_confirmation =
            !self.new_only && (preserve_extras || self.previous_scope != Some(scope.as_str()));
        let journal = self.journal.filter(|_| !self.compare_contents);
        if journal.is_some() {
            crate::backup::check_separate_directories(self.source, self.destination)
                .map_err(|e| e.to_string())?;
        }
        if existed && !needs_confirmation {
            if let Some(count) = journal.and_then(|p| p.unchanged()) {
                let stats = CopyStats {
                    checked: count,
                    skipped: count,
                    ..Default::default()
                };
                report(COMPARING, &stats);
                return Ok(SyncOutcome {
                    scope,
                    stats,
                    changed: false,
                    retired: 0,
                    retirement_path: None,
                });
            }
        }
        let using_ledger = plan.is_some();
        let observed = plan.as_ref().map(|p| p.tree.clone());
        let selected = plan
            .as_ref()
            .filter(|p| p.preserve_extras && existed)
            .map(|p| {
                p.tree
                    .iter()
                    .map(|(path, entry)| (destination_key(path), (path, entry)))
                    .collect()
            });
        let read_disk = || inspect_destination(destination, selected.as_ref(), None);
        let (original, disk) = timed(&mut metrics.discovery, || {
            rayon::join(
                || {
                    if let Some(tree) = observed {
                        return Ok(tree);
                    }
                    journal.and_then(|p| p.source.as_ref()).map_or_else(
                        || read_source().map(std::sync::Arc::new),
                        |v| Ok(v.tree.clone()),
                    )
                },
                || {
                    journal.and_then(|p| p.destination.as_ref()).map_or_else(
                        || read_disk().map(std::sync::Arc::new),
                        |v| Ok(v.tree.clone()),
                    )
                },
            )
        });
        let original = original?;
        let disk = disk?;
        let original_paths: HashMap<_, _> = original
            .keys()
            .map(|path| (destination_key(path), path))
            .collect();
        if original_paths.len() != original.len() {
            return Err("同期先で同じ名前になる項目がコピー元にあります。".into());
        }
        if existed
            && !needs_confirmation
            && plan.is_none()
            && !self.compare_contents
            && !self.verify_matching
            && journal.is_none_or(|p| p.tracked_sides_unchanged())
        {
            if let Some(count) = unchanged_file_count(&original, &disk) {
                let stats = CopyStats {
                    checked: count,
                    skipped: count,
                    ..Default::default()
                };
                report(COMPARING, &stats);
                return Ok(SyncOutcome {
                    scope,
                    stats,
                    changed: false,
                    retired: 0,
                    retirement_path: None,
                });
            }
        }
        let mut retired = Vec::<PathBuf>::new();
        let mut items = Vec::new();
        let mut retired_count = 0;
        let mut retained_directories = HashSet::new();
        for (path, kind) in disk.iter() {
            if original
                .get(path)
                .is_some_and(|wanted| same_kind(wanted, kind))
            {
                if *kind == Entry::Directory {
                    retained_directories.insert(path.clone());
                }
                continue;
            }
            let is_top_level = path.parent().is_none_or(|parent| {
                parent.as_os_str().is_empty() || retained_directories.contains(parent)
            });
            if is_top_level {
                retired.push(path.clone());
            }
            if using_ledger
                && path
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(RETIRED_FOLDER))
            {
                return Err("同期先に退避領域が含まれています。".into());
            }
            retired_count += 1;
            if needs_confirmation {
                items.push(if *kind == Entry::Directory {
                    format!("{}/", path.display())
                } else {
                    path.display().to_string()
                });
            }
        }
        if needs_confirmation {
            (self.confirm)(SyncPreview {
                name: self.name.to_owned(),
                destination: self.destination.display().to_string(),
                items,
            })?;
        }
        let mut replacements = BTreeMap::<&Path, &Path>::new();
        let mut extras = Vec::new();
        for path in &retired {
            if let Some(source_path) = original_paths.get(&destination_key(path)) {
                replacements.insert(source_path.as_path(), path.as_path());
            } else {
                extras.push(path);
            }
        }
        let is_replacement = |path: &Path| {
            path.ancestors()
                .any(|ancestor| replacements.contains_key(ancestor))
        };
        let parent = self
            .destination
            .parent()
            .ok_or("同期先に親フォルダがありません。")?;
        let mut staging = None;
        let mut before_write = Some(before_write);
        let mut begin = |metrics: &mut CopyMetrics| {
            before_write
                .take()
                .map_or(Ok(()), |f| timed(&mut metrics.ledger_write, f))
        };
        let mut changed = !existed || !retired.is_empty();
        let mut stats = CopyStats::default();
        let mut copies = Vec::new();
        let mut staged_parents = HashSet::new();
        for (path, wanted) in original.iter() {
            if existed && *wanted == Entry::Directory && !is_replacement(path) {
                changed |= !retained_directories.contains(path);
                continue;
            }
            let source = match plan.as_ref().and_then(|p| p.inputs) {
                Some(inputs) => inputs
                    .get(path)
                    .ok_or("コピー元の対応がありません。")?
                    .clone(),
                None => self.source.join(path),
            };
            let destination = self.destination.join(path);
            let saved = disk.get(path);
            let verified = self.managed_destination
                && !needs_confirmation
                && !self.verify_matching
                && saved == Some(wanted)
                && journal.is_some_and(|p| p.verified_entry(path));
            let planned = plan
                .as_ref()
                .and_then(|p| p.decisions.get(path))
                .copied()
                .filter(|_| {
                    !is_replacement(path) && saved.is_some_and(|entry| same_kind(entry, wanted))
                });
            let needs_copy = if *wanted == Entry::Directory {
                true
            } else if let Some(copy) = planned {
                copy
            } else {
                !verified
                    && timed(&mut metrics.comparison, || {
                        wanted.needs_copy(
                            saved,
                            &source,
                            &destination,
                            self.compare_contents
                                || self.verify_matching
                                || needs_confirmation
                                || journal.is_some_and(|p| p.verify(path)),
                            self.compare_contents,
                            self.catalog,
                        )
                    })
                    .map_err(|e| format!("{}: {e}", destination.display()))?
            };
            if needs_copy {
                if staging.is_none() {
                    begin(metrics)?;
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    staging = Some(StagingDir(Some(
                        tempfile::Builder::new()
                            .prefix(".repoharbor-sync-")
                            .tempdir_in(parent)
                            .map_err(|e| e.to_string())?,
                    )));
                }
                let staged = staging.as_ref().unwrap().path().join("tree").join(path);
                if *wanted == Entry::Directory {
                    fs::create_dir_all(&staged).map_err(|e| e.to_string())?;
                    continue;
                }
                let parent = staged.parent().unwrap();
                if !staged_parents.contains(parent) {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    staged_parents.insert(parent.to_owned());
                }
                if let Entry::File { size, modified, .. } = wanted {
                    copies.push(PendingCopy {
                        path,
                        staged,
                        job: CopyJob::new(source, destination, *size, *modified)
                            .with_flush(using_ledger),
                    });
                }
            } else {
                stats.skipped += 1;
            }
            stats.checked += 1;
            if stats.checked.is_multiple_of(50) {
                report(COMPARING, &stats);
            }
        }
        if let Some(staging) = &staging {
            report("差分ファイルを一時領域にコピー中...", &stats);
            let settings = CopySettings::for_paths(self.source, staging.path(), copies.len());
            metrics.workers = settings.workers;
            let order = settings.small_file_order(copies.iter().map(|copy| &copy.job));
            timed(&mut metrics.staging, || {
                stage_jobs(
                    &copies,
                    settings.workers,
                    order,
                    |copy| copy.job.parent(),
                    |copy| copy.stage(settings.backend),
                )
            })?;
        }
        // With nothing to apply there is no write or retirement to protect with a second walk.
        if !changed && copies.is_empty() && !needs_confirmation {
            if let Some(pair) = journal {
                pair.confirm(stats.checked);
            }
            report(COMPARING, &stats);
            return Ok(SyncOutcome {
                scope,
                stats,
                changed: false,
                retired: 0,
                retirement_path: None,
            });
        }
        // Writes to the common destination hold the app's destination lock.
        report(RECHECKING, &stats);
        let recheck_destination =
            !self.managed_destination || needs_confirmation || self.compare_contents;
        let (current_source, current_disk) = timed(&mut metrics.recheck, || {
            if recheck_destination {
                let (source, disk) = rayon::join(&read_source, &read_disk);
                Ok::<_, String>((source?, Some(disk?)))
            } else {
                Ok((read_source()?, None))
            }
        })?;
        if current_source != *original
            || current_disk.is_some_and(|tree| tree != *disk)
            || folder_scope(self.source, self.destination, self.revision)? != scope
            || check_directory(self.destination)? != existed
        {
            return Err("確認後にコピー元または保存先が変わりました。再実行してください。".into());
        }
        if changed {
            // Empty-directory creation and retirement can publish without staging a file.
            begin(metrics)?;
        }
        timed(&mut metrics.catalog, || -> Result<(), String> {
            let Some(catalog) = self.catalog else {
                return Ok(());
            };
            if existed {
                let resolved_payload = self
                    .managed_destination
                    .then(|| destination.canonicalize())
                    .transpose()
                    .map_err(|e| e.to_string())?;
                for path in &retired {
                    catalog
                        .before_write(&destination.join(path), true)
                        .map_err(|e| e.to_string())?;
                }
                for copy in copies.iter().filter(|copy| !is_replacement(copy.path)) {
                    resolved_payload
                        .as_ref()
                        .map_or_else(
                            || catalog.before_write(&copy.job.destination, false),
                            |root| catalog.before_file_in_resolved_parent(&root.join(copy.path)),
                        )
                        .map_err(|e| e.to_string())?;
                }
            } else {
                catalog
                    .before_write(destination, true)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
        let record = |copy: &PendingCopy<'_>, stats: &mut CopyStats, metrics: &mut CopyMetrics| {
            stats.copied += 1;
            stats.bytes += copy.job.size();
            if let Some(catalog) = self.catalog {
                timed(&mut metrics.catalog, || {
                    let _ = catalog.copied(copy.job.modified(), &copy.job.destination);
                });
            }
        };
        if !existed {
            if let Some(ready) = &staging {
                timed(&mut metrics.publication, || {
                    publish_new(&ready.path().join("tree"), self.destination)
                })
                .map_err(|e| format!("{}: {e}", self.destination.display()))?;
                for copy in &copies {
                    record(copy, &mut stats, metrics);
                }
                report(PUBLISHING, &stats);
                return Ok(SyncOutcome {
                    scope,
                    stats,
                    changed: true,
                    retired: 0,
                    retirement_path: None,
                });
            }
        }
        let mut retirement_path = None;
        let mut retire = |path: &Path| -> Result<PathBuf, String> {
            if retirement_path.is_none() {
                retirement_path = Some(crate::retention::keep_archive(retirement_folder(
                    self.destination,
                )?)?);
            }
            let backup = retirement_path.as_ref().unwrap().join(path);
            fs::create_dir_all(backup.parent().unwrap()).map_err(|e| e.to_string())?;
            fs::rename(self.destination.join(path), &backup)
                .map_err(|e| format!("{} を退避できません: {e}", backup.display()))?;
            Ok(backup)
        };
        let apply = (|| -> Result<(), String> {
            if !existed {
                timed(&mut metrics.publication, || {
                    if self.new_only {
                        fs::create_dir_all(parent)?;
                        fs::create_dir(self.destination)
                    } else {
                        fs::create_dir_all(self.destination)
                    }
                })
                .map_err(|e| e.to_string())?;
            }
            for (path, kind) in original.iter() {
                if *kind == Entry::Directory
                    && !retained_directories.contains(path)
                    && !is_replacement(path)
                {
                    timed(&mut metrics.publication, || {
                        fs::create_dir(self.destination.join(path))
                    })
                    .map_err(|e| e.to_string())?;
                }
            }
            for copy in &copies {
                if !is_replacement(copy.path) {
                    timed(&mut metrics.publication, || {
                        if disk.contains_key(copy.path) {
                            install_temp_file(&copy.staged, &copy.job.destination)
                        } else {
                            publish_new(&copy.staged, &copy.job.destination)
                        }
                    })
                    .map_err(|e| format!("{}: {e}", copy.job.destination.display()))?;
                    record(copy, &mut stats, metrics);
                    if stats.copied.is_multiple_of(50) {
                        report(PUBLISHING, &stats);
                    }
                }
            }
            if !retired.is_empty() && timed(&mut metrics.recheck, &read_source)? != *original {
                return Err("コピー元が変更されたため、退避を中止しました。".into());
            }
            if let Some(staging) = &staging {
                for (&source_path, &old_path) in &replacements {
                    let archived = timed(&mut metrics.publication, || retire(old_path))?;
                    if let Err(error) = timed(&mut metrics.publication, || {
                        publish_new(
                            &staging.path().join("tree").join(source_path),
                            &self.destination.join(source_path),
                        )
                    }) {
                        let old = self.destination.join(old_path);
                        fs::rename(&archived, &old).map_err(|restore| {
                            format!(
                                "{} の置き換えに失敗しました: {error}。復元エラー: {restore}",
                                old.display()
                            )
                        })?;
                        return Err(format!(
                            "{} の置き換えに失敗しました: {error}",
                            old.display()
                        ));
                    }
                    let first = copies.partition_point(|copy| copy.path < source_path);
                    for copy in copies[first..]
                        .iter()
                        .take_while(|copy| copy.path.starts_with(source_path))
                    {
                        record(copy, &mut stats, metrics);
                    }
                }
            }
            for path in extras {
                timed(&mut metrics.publication, || retire(path))?;
            }
            Ok(())
        })();
        if let Err(error) = apply {
            report(PUBLISHING, &stats);
            return Err(match &retirement_path {
                Some(path) => format!("{error} 退避先: {}", path.display()),
                None => error,
            });
        }
        report(PUBLISHING, &stats);
        Ok(SyncOutcome {
            scope,
            changed: changed || stats.copied > 0,
            stats,
            retired: retired_count,
            retirement_path,
        })
    }
}
