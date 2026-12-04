use crate::backup::{
    copy_file_safely, install_temp_file, resolved_path, should_sync_file, CopyStats,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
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

#[derive(PartialEq, Eq)]
pub enum Entry {
    Directory,
    File(u64, SystemTime),
}

pub type Tree = BTreeMap<PathBuf, Entry>;

impl Entry {
    pub fn file(metadata: &fs::Metadata) -> io::Result<Self> {
        Ok(Self::File(metadata.len(), metadata.modified()?))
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
    let mut tree = Tree::new();
    if !check_directory(destination)? {
        return Ok(tree);
    }
    for entry in WalkDir::new(destination).min_depth(1) {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let relative = path.strip_prefix(destination).map_err(|e| e.to_string())?;
        let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        if is_link(&metadata) || !(metadata.is_dir() || metadata.is_file()) {
            return Err(format!(
                "同期先にリンクまたは特殊ファイルがあります: {}",
                path.display()
            ));
        }
        let kind = if metadata.is_dir() {
            Entry::Directory
        } else {
            Entry::file(&metadata).map_err(|e| e.to_string())?
        };
        tree.insert(relative.to_owned(), kind);
    }
    Ok(tree)
}

fn same_kind(a: &Entry, b: &Entry) -> bool {
    matches!(
        (a, b),
        (Entry::Directory, Entry::Directory) | (Entry::File(..), Entry::File(..))
    )
}

fn path_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_owned()
    }
}

pub fn has_changes(tree: &Tree, source: &Path, destination: &Path) -> Result<bool, String> {
    if !check_directory(destination)? {
        return Ok(true);
    }
    let disk = destination_tree(destination)?;
    Ok(tree.len() != disk.len()
        || tree.iter().any(|(path, entry)| match disk.get(path) {
            Some(saved) if same_kind(entry, saved) => {
                entry != saved
                    && crate::backup::should_copy_file(&source.join(path), &destination.join(path))
            }
            _ => true,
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
    pub name: &'a str,
    pub source: &'a Path,
    pub destination: &'a Path,
    pub previous_scope: Option<&'a str>,
    pub revision: Option<&'a str>,
    pub confirm: &'a ConfirmSync<'a>,
}

pub struct SyncOutcome {
    pub scope: String,
    pub stats: CopyStats,
    pub changed: bool,
    pub retired: usize,
    pub retirement_path: Option<PathBuf>,
}

impl FolderSync<'_> {
    pub fn run(
        &self,
        read_source: impl Fn() -> Result<Tree, String>,
        report: impl Fn(&CopyStats),
    ) -> Result<SyncOutcome, String> {
        let scope = folder_scope(self.source, self.destination, self.revision)?;
        let retired_parent = retirement_parent(self.destination)?;
        crate::backup::check_separate_directories(self.source, &retired_parent)
            .map_err(|e| e.to_string())?;
        if self.destination.ancestors().any(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(RETIRED_FOLDER))
        }) {
            return Err("退避先の中を同期することはできません。".into());
        }
        let original = read_source()?;
        let disk = destination_tree(self.destination)?;
        let existed = check_directory(self.destination)?;
        let mut retired = Vec::<PathBuf>::new();
        let mut items = Vec::new();
        let mut retained_directories = HashSet::new();
        for (path, kind) in &disk {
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
            items.push(if *kind == Entry::Directory {
                format!("{}/", path.display())
            } else {
                path.display().to_string()
            });
        }
        let retired_count = items.len();
        if self.previous_scope != Some(scope.as_str()) {
            (self.confirm)(SyncPreview {
                name: self.name.to_owned(),
                destination: self.destination.display().to_string(),
                items,
            })?;
        }
        let original_paths: BTreeMap<_, _> =
            original.keys().map(|path| (path_key(path), path)).collect();
        if original_paths.len() != original.len() {
            return Err("同期先で同じ名前になる項目がコピー元にあります。".into());
        }
        let mut replacements = BTreeMap::<&Path, &Path>::new();
        let mut extras = Vec::new();
        for path in &retired {
            if let Some(source_path) = original_paths.get(&path_key(path)) {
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
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut staging = None;
        let mut changed = !existed || !retired.is_empty();
        let mut stats = CopyStats::default();
        let mut copies = Vec::new();
        for (path, wanted) in &original {
            if *wanted == Entry::Directory && !is_replacement(path) {
                changed |= !retained_directories.contains(path);
                continue;
            }
            let source = self.source.join(path);
            let destination = self.destination.join(path);
            let needs_copy = *wanted == Entry::Directory
                || !disk.get(path).is_some_and(|saved| same_kind(wanted, saved))
                || should_sync_file(&source, &destination);
            if needs_copy {
                if staging.is_none() {
                    staging = Some(
                        tempfile::Builder::new()
                            .prefix(".repoharbor-sync-")
                            .tempdir_in(parent)
                            .map_err(|e| e.to_string())?,
                    );
                }
                let staged = staging.as_ref().unwrap().path().join(path);
                if *wanted == Entry::Directory {
                    fs::create_dir_all(&staged).map_err(|e| e.to_string())?;
                    continue;
                }
                stats.bytes += copy_file_safely(&source, &staged)
                    .map_err(|e| format!("{}: {e}", source.display()))?;
                copies.push((path, staged, destination));
            } else {
                stats.skipped += 1;
            }
            stats.checked += 1;
            if stats.checked.is_multiple_of(50) {
                report(&stats);
            }
        }
        if folder_scope(self.source, self.destination, self.revision)? != scope
            || read_source()? != original
            || check_directory(self.destination)? != existed
            || destination_tree(self.destination)? != disk
        {
            return Err("確認後にコピー元または保存先が変わりました。再実行してください。".into());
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
            fs::create_dir_all(self.destination).map_err(|e| e.to_string())?;
            for (path, kind) in &original {
                if *kind == Entry::Directory && !is_replacement(path) {
                    fs::create_dir_all(self.destination.join(path)).map_err(|e| e.to_string())?;
                }
            }
            for (path, staged, destination) in &copies {
                if !is_replacement(path) {
                    install_temp_file(staged, destination)
                        .map_err(|e| format!("{}: {e}", destination.display()))?;
                }
            }
            if !retired.is_empty() && read_source()? != original {
                return Err("コピー元が変更されたため、退避を中止しました。".into());
            }
            if let Some(staging) = &staging {
                for (&source_path, &old_path) in &replacements {
                    let archived = retire(old_path)?;
                    if let Err(error) = fs::rename(
                        staging.path().join(source_path),
                        self.destination.join(source_path),
                    ) {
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
                }
            }
            for path in extras {
                retire(path)?;
            }
            Ok(())
        })();
        if let Err(error) = apply {
            return Err(match &retirement_path {
                Some(path) => format!("{error} 退避先: {}", path.display()),
                None => error,
            });
        }
        stats.copied = copies.len();
        report(&stats);
        Ok(SyncOutcome {
            scope,
            changed: changed || stats.copied > 0,
            stats,
            retired: retired_count,
            retirement_path,
        })
    }
}
