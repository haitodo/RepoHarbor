use crate::matcher::{local_changed, output_paths, outputs_exist};
use crate::models::{
    BackupResult, BackupStateEntry, BackupStateMap, CustomBackupTarget, MatchedRepo,
};
use crate::repo_storage::{bind_backup, github_repo};
use crate::scanner::inspect_git_repository;
use crate::sync::{self, ConfirmSync, Entry, FolderSync, SyncOutcome, Tree};
use chrono::Local;
use filetime::{set_file_mtime, FileTime};
use glob::Pattern;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn create_silent_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[derive(Default)]
pub(crate) struct CopyStats {
    pub checked: usize,
    pub skipped: usize,
    pub copied: usize,
    pub bytes: u64,
}

#[derive(Clone, Copy)]
enum ContentCheck {
    MetadataOnly,
    AmbiguousTimestamps,
    MatchingTimestamps,
}

/// Copy through a temporary file so an interrupted backup never leaves a
/// truncated destination file. The final rename is atomic on the same volume.
pub(crate) fn copy_file_safely(src: &Path, dest: &Path) -> io::Result<u64> {
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"))?;
    fs::create_dir_all(parent)?;

    let temp = tempfile::Builder::new()
        .prefix(".repoharbor-")
        .tempfile_in(parent)?
        .into_temp_path();
    let before = fs::metadata(src)?;
    let result = (|| {
        let bytes = fs::copy(src, &temp)?;
        let after = fs::metadata(src)?;
        if bytes != before.len()
            || bytes != after.len()
            || before.modified()? != after.modified()?
        {
            return Err(io::Error::other(format!(
                "コピー中にファイルが変更されました: {}",
                src.display()
            )));
        }
        let copied = fs::metadata(&temp)?;
        if copied.modified()? != before.modified()? {
            // fs::copy also copies the read-only attribute. Windows denies opening
            // that copy for a timestamp change until the attribute is cleared.
            #[cfg(windows)]
            if copied.permissions().readonly() {
                let mut writable = copied.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                writable.set_readonly(false);
                fs::set_permissions(&temp, writable)?;
            }
            set_file_mtime(&temp, FileTime::from_last_modification_time(&before))?;
            #[cfg(windows)]
            if copied.permissions().readonly() {
                fs::set_permissions(&temp, copied.permissions())?;
            }
        }
        install_temp_file(&temp, dest)?;
        Ok(bytes)
    })();
    if result.is_err() {
        let _ = remove_file_safely(&temp);
    }
    result
}

pub(crate) fn install_temp_file(temp: &Path, dest: &Path) -> io::Result<()> {
    let replaced = fs::rename(temp, dest);
    #[cfg(windows)]
    if replaced
        .as_ref()
        .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
    {
        let meta = fs::symlink_metadata(dest)?;
        if meta.is_file() && meta.permissions().readonly() {
            let original = meta.permissions();
            let mut writable = original.clone();
            #[allow(clippy::permissions_set_readonly_false)] // Windows read-only attribute
            writable.set_readonly(false);
            fs::set_permissions(dest, writable)?;
            if let Err(e) = fs::rename(temp, dest) {
                fs::set_permissions(dest, original)?;
                return Err(e);
            }
            return Ok(());
        }
    }
    replaced
}

fn remove_file_safely(path: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_symlink() && meta.permissions().readonly() {
            let mut perms = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    fs::remove_file(path)
}

pub(crate) fn remove_dir_all_safely(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in WalkDir::new(dir).into_iter().filter_map(|e| e.ok()) {
        if let Ok(meta) = fs::symlink_metadata(entry.path()) {
            if !meta.file_type().is_symlink() && meta.permissions().readonly() {
                let mut perms = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = fs::set_permissions(entry.path(), perms);
            }
        }
    }
    fs::remove_dir_all(dir)
}

fn replace_file_from_temp(temp: &Path, dest: &Path) -> Result<(), String> {
    install_temp_file(temp, dest).map_err(|e| format!("{}: {}", dest.display(), e))
}

/// 単一リポジトリのバックアップ実行
#[cfg(test)]
pub fn perform_backup_single(
    repo: &MatchedRepo,
    backup_dest: &str,
    custom_excludes: &[String],
    github_token: Option<&str>,
    state_map: &mut BackupStateMap,
) -> BackupResult {
    perform_backup_single_with_progress(
        repo,
        backup_dest,
        custom_excludes,
        github_token,
        state_map,
        &|_| Ok(()),
        |_, _, _, _, _| {},
    )
}

/// ステップ進捗コールバック付きの単一リポジトリバックアップ実行
pub(crate) fn perform_backup_single_with_progress<F>(
    repo: &MatchedRepo,
    backup_dest: &str,
    custom_excludes: &[String],
    github_token: Option<&str>,
    state_map: &mut BackupStateMap,
    confirm: &ConfirmSync<'_>,
    on_step: F,
) -> BackupResult
where
    F: Fn(&str, usize, usize, usize, u64),
{
    let timestamp = Local::now().to_rfc3339();
    let dest_path = Path::new(backup_dest);

    if backup_dest.trim().is_empty() || !dest_path.exists() {
        return BackupResult {
            repo_name: repo.name.clone(),
            success: false,
            skipped: false,
            message: format!(
                "バックアップ先 ({}) にアクセスできません。外付けドライブが接続されているか確認してください。",
                backup_dest
            ),
            source_files_copied: 0,
            bundle_created: false,
            timestamp,
            target_type: "GitRepo".to_string(),
            ..Default::default()
        };
    }

    on_step("バックアップ初期化中...", 0, 0, 0, 0);

    let fail = |message: String| BackupResult {
        repo_name: repo.name.clone(),
        timestamp: timestamp.clone(),
        target_type: "GitRepo".into(),
        message,
        ..Default::default()
    };
    if let Err(error) = bind_backup(repo, state_map, &[], None) {
        return fail(error);
    }
    let previous = state_map.get(&repo.id);
    let Some((repos_dir, history_path)) = output_paths(repo, dest_path, previous) else {
        return fail("記録されたバックアップ先が無効です。".into());
    };
    let mirrors_dir = dest_path.join("GitMirror");
    let logs_dir = dest_path.join("Logs");
    let local = if let Some(path) = &repo.local_path {
        let path = Path::new(path);
        if let Err(e) = check_separate_directories(path, &repos_dir) {
            return fail(e.to_string());
        }
        // A backup drive inside a worktree would itself appear in git ls-files.
        if resolved_path(dest_path)
            .and_then(|dest| Ok(dest.starts_with(path.canonicalize()?)))
            .unwrap_or(true)
        {
            return fail("バックアップ先がコピー元の中にあります。".into());
        }
        match inspect_git_repository(path) {
            Some(local) => Some(local),
            None => {
                return fail(format!(
                    "Git リポジトリを確認できません: {}",
                    path.display()
                ))
            }
        }
    } else {
        None
    };
    let unchanged = local
        .as_ref()
        .map_or(!repo.needs_backup && previous.is_some(), |l| {
            !local_changed(l, previous, custom_excludes)
        });
    let no_refs = local
        .as_ref()
        .is_some_and(|l| l.refs_version.as_deref() == Some("empty"));
    let history_current = no_refs
        || local
            .as_ref()
            .is_some_and(|l| previous.is_some_and(|s| s.refs_version == l.refs_version))
            && history_path.is_file();

    if let Err(error) = fs::create_dir_all(&mirrors_dir).and_then(|_| fs::create_dir_all(&logs_dir))
    {
        return BackupResult {
            repo_name: repo.name.clone(),
            success: false,
            skipped: false,
            message: format!("backup folders could not be created: {error}"),
            source_files_copied: 0,
            bundle_created: false,
            timestamp,
            target_type: "GitRepo".to_string(),
            ..Default::default()
        };
    }

    let previous_scope = previous.and_then(|entry| entry.sync_scope.as_deref());
    let remote_scope = if repo.sync_deletions && local.is_none() {
        match sync::scope(
            repo.remote_url.as_deref().unwrap_or_default(),
            &history_path,
            repo.sync_revision.as_deref(),
        ) {
            Ok(scope) => Some(scope),
            Err(error) => return fail(error),
        }
    } else {
        None
    };
    if unchanged
        && outputs_exist(repo, dest_path, previous)
        && local.is_none()
        && !repo.sync_deletions
        && remote_scope.as_deref() == previous_scope
    {
        on_step("最新状態のためスキップ", 0, 0, 0, 0);
        let result = BackupResult {
            repo_name: repo.name.clone(),
            success: true,
            skipped: true,
            message: "既に最新の状態です（変更がないためスキップされました）。".to_string(),
            source_files_copied: 0,
            bundle_created: false,
            timestamp: timestamp.clone(),
            target_type: "GitRepo".to_string(),
            ..Default::default()
        };

        let log_file = logs_dir.join(format!("backup_{}.log", Local::now().format("%Y%m%d")));
        let log_entry = format!(
            "[{}] Repo: {}, Status: SKIPPED, Copied: 0 files, Bundle: false, Message: {}\n",
            timestamp, repo.name, result.message
        );
        let _ = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_file)
            .and_then(|mut f| std::io::Write::write_all(&mut f, log_entry.as_bytes()));

        return result;
    }

    // Glob パターンのコンパイル
    let compiled_patterns = match custom_excludes
        .iter()
        .map(|p| Pattern::new(p))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(patterns) => patterns,
        Err(e) => return fail(format!("無効な除外パターン: {e}")),
    };

    let mut result = BackupResult {
        repo_name: repo.name.clone(),
        success: true,
        skipped: false,
        message: String::new(),
        source_files_copied: 0,
        bundle_created: false,
        timestamp: timestamp.clone(),
        target_type: "GitRepo".to_string(),
        ..Default::default()
    };

    let mut bundle_rel_path = None;
    let mut sync_scope = None;
    let mut sync_changed = false;

    if let Some(ref local_path_str) = repo.local_path {
        let local_path = Path::new(local_path_str);
        if local_path.exists() {
            // ローカルバックアップ用ディレクトリを作成
            if !repo.sync_deletions {
                if let Err(error) = fs::create_dir_all(&repos_dir) {
                    return fail(format!("保存先を作成できません: {error}"));
                }
            }

            // 1. ローカルソースコードの差分コピー
            let report_source = |stats: &CopyStats| {
                on_step(
                    "ソースファイルの差分確認・コピー中...",
                    stats.checked,
                    stats.skipped,
                    stats.copied,
                    stats.bytes,
                );
            };
            report_source(&CopyStats::default());
            let verify_existing = previous.is_none_or(|entry| entry.worktree_version.is_none());
            let verify_dirty =
                !verify_existing && !unchanged && local.as_ref().is_some_and(|l| l.is_dirty);
            let copy = if repo.sync_deletions {
                let folder = FolderSync {
                    name: &repo.name,
                    source: local_path,
                    destination: &repos_dir,
                    previous_scope,
                    confirm,
                    revision: repo.sync_revision.as_deref(),
                };
                folder
                    .run(
                        || local_tree(local_path, &repos_dir, &compiled_patterns),
                        report_source,
                    )
                    .map(|outcome| {
                        sync_changed = outcome.changed || previous_scope != Some(&outcome.scope);
                        result.message = sync_message(&outcome);
                        result.retired_entries = outcome.retired;
                        sync_scope = Some(outcome.scope);
                        outcome.stats
                    })
            } else {
                copy_local_source_files(
                    local_path,
                    &repos_dir,
                    &compiled_patterns,
                    verify_existing,
                    verify_dirty,
                    report_source,
                )
            };
            match copy {
                Ok(stats) => {
                    result.source_files_copied = stats.copied;
                    result.files_checked = stats.checked;
                    result.files_skipped = stats.skipped;
                    result.bytes_transferred = stats.bytes;
                }
                Err(e) if e == sync::CANCELLED => {
                    return BackupResult {
                        cancelled: true,
                        ..fail(e)
                    };
                }
                Err(e) => {
                    result.success = false;
                    result
                        .message
                        .push_str(&format!("ソースファイルコピー失敗: {}; ", e));
                }
            }

            // 2. git bundle による Git 履歴バックアップ

            let bundle_name = history_path.file_name().unwrap().to_string_lossy();

            if !result.success && repo.sync_deletions {
                // A declined or failed sync must not update the backup bundle.
            } else if history_current {
                if !no_refs {
                    bundle_rel_path = Some(format!("GitMirror/{bundle_name}"));
                }
            } else {
                on_step(
                    "Git bundle 生成中...",
                    result.files_checked,
                    result.files_skipped,
                    result.source_files_copied,
                    result.bytes_transferred,
                );
                match create_git_bundle(local_path, &history_path) {
                    Ok(_) => {
                        result.bundle_created = true;
                        bundle_rel_path = Some(format!("GitMirror/{}", bundle_name));
                    }
                    Err(e) => {
                        result.success = false;
                        result
                            .message
                            .push_str(&format!("Git bundle 生成失敗: {}; ", e));
                    }
                }
            }
        } else {
            result.success = false;
            result
                .message
                .push_str("指定されたローカルパスが存在しません。");
        }
    } else if let Some(ref remote_url) = repo.remote_url {
        // ローカル無し: git clone --mirror または git remote update
        on_step("リモートミラー同期中...", 0, 0, 0, 0);
        match sync_remote_mirror(
            remote_url,
            &history_path,
            github_token,
            repo.sync_deletions,
            (remote_scope.as_deref() != previous_scope).then_some((repo.name.as_str(), confirm)),
        ) {
            Ok((message, retired)) => {
                result.message = message;
                result.retired_entries = retired;
                sync_scope = remote_scope;
                result.bundle_created = true;
                bundle_rel_path = Some(format!(
                    "GitMirror/{}",
                    history_path.file_name().unwrap().to_string_lossy()
                ));
            }
            Err(e) if e == sync::CANCELLED => {
                return BackupResult {
                    cancelled: true,
                    ..fail(e)
                };
            }
            Err(e) => {
                result.success = false;
                result
                    .message
                    .push_str(&format!("リモートミラー取得失敗: {}; ", e));
            }
        }
    } else {
        result.success = false;
        result.message = "ローカルパスもリモートURLもありません。".to_string();
    }

    if result.success {
        result.skipped = unchanged
            && history_current
            && result.source_files_copied == 0
            && !sync_changed
            && sync_scope.as_deref() == previous_scope;
        if result.message.is_empty() {
            if result.source_files_copied > 0 {
                result.message = format!(
                    "正常にバックアップされました。（新規・更新ファイル: {}件）",
                    result.source_files_copied
                );
            } else if result.bundle_created {
                result.message =
                    "正常にバックアップされました。（ソース変更なし / Git bundle更新）".to_string();
            } else {
                result.message = "正常にバックアップされました。".to_string();
            }
        }

        // backup_state の更新
        let entry = BackupStateEntry {
            head: local.as_ref().and_then(|l| l.head_sha.clone()),
            last_backup: Some(timestamp.clone()),
            source: if repo.local_path.is_some() {
                "Local".to_string()
            } else {
                "GitHub".to_string()
            },
            bundle: bundle_rel_path,
            repo_dir: local.as_ref().and_then(|_| previous?.repo_dir.clone()),
            source_path: repo.local_path.clone(),
            github_repo: github_repo(repo.remote_url.as_deref()),
            worktree_version: local.as_ref().and_then(|l| l.worktree_version.clone()),
            refs_version: local.as_ref().and_then(|l| l.refs_version.clone()),
            excludes: custom_excludes.to_vec(),
            sync_scope,
        };
        if !result.skipped {
            state_map.insert(repo.id.clone(), entry);
        }
    }

    result.local_repo = local;

    // ログ書き込み
    let log_file = logs_dir.join(format!("backup_{}.log", Local::now().format("%Y%m%d")));
    let status_str = if result.skipped {
        "SKIPPED"
    } else if result.success {
        "SUCCESS"
    } else {
        "FAILED"
    };
    let log_entry = format!(
        "[{}] Repo: {}, Status: {}, Checked: {}, Skipped: {}, Copied: {} files, Bytes: {}, Bundle: {}, Message: {}\n",
        timestamp,
        repo.name,
        status_str,
        result.files_checked,
        result.files_skipped,
        result.source_files_copied,
        result.bytes_transferred,
        result.bundle_created,
        result.message
    );
    let _ = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file)
        .and_then(|mut f| std::io::Write::write_all(&mut f, log_entry.as_bytes()));

    result
}

/// ローカルのGit管理ファイルおよび未追跡ファイルをコピー (.gitignore尊重, カスタム除外適用)
fn copy_local_source_files(
    src_dir: &Path,
    dest_dir: &Path,
    exclude_patterns: &[Pattern],
    verify_existing: bool,
    verify_dirty: bool,
    report_progress: impl Fn(&CopyStats),
) -> Result<CopyStats, String> {
    let mut stats = CopyStats::default();
    visit_local_source_files(
        src_dir,
        dest_dir,
        exclude_patterns,
        verify_dirty,
        true,
        |src, meta, dest, dirty| {
            stats.checked += 1;
            let check = if verify_existing || dirty {
                ContentCheck::MatchingTimestamps
            } else {
                ContentCheck::AmbiguousTimestamps
            };
            if file_needs_copy(src, meta, dest, check) {
                let bytes =
                    copy_file_safely(src, dest).map_err(|e| format!("{}: {e}", src.display()))?;
                stats.copied += 1;
                stats.bytes += bytes;
            } else {
                stats.skipped += 1;
            }
            if stats.checked.is_multiple_of(50) {
                report_progress(&stats);
            }
            Ok(false)
        },
    )?;
    report_progress(&stats);
    Ok(stats)
}

fn local_tree(src: &Path, dest: &Path, patterns: &[Pattern]) -> Result<Tree, String> {
    let mut tree = Tree::new();
    visit_local_source_files(src, dest, patterns, false, false, |_, meta, path, _| {
        let relative = path.strip_prefix(dest).map_err(|e| e.to_string())?;
        for parent in relative
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            tree.insert(parent.to_owned(), Entry::Directory);
        }
        tree.insert(
            relative.to_owned(),
            Entry::file(meta).map_err(|e| e.to_string())?,
        );
        Ok(false)
    })?;
    Ok(tree)
}

fn sync_message(outcome: &SyncOutcome) -> String {
    let mut message = format!(
        "同期完了（{}件更新 / {}件退避）",
        outcome.stats.copied, outcome.retired
    );
    if let Some(path) = &outcome.retirement_path {
        message.push_str(&format!(" 退避先: {}", path.display()));
    }
    message
}

pub(crate) fn repo_sync_needed(
    repo: &MatchedRepo,
    destination: &Path,
    previous: Option<&BackupStateEntry>,
    exclusions: &[String],
    inspect_files: bool,
) -> bool {
    let Some((worktree, mirror)) = output_paths(repo, destination, previous) else {
        return true;
    };
    let recorded_scope = previous.and_then(|entry| entry.sync_scope.as_deref());
    let Some(source) = repo.local_path.as_deref().map(Path::new) else {
        return sync::scope(
            repo.remote_url.as_deref().unwrap_or_default(),
            &mirror,
            repo.sync_revision.as_deref(),
        )
        .map_or(true, |scope| recorded_scope != Some(scope.as_str()));
    };
    if repo.local_git_status.as_deref() == Some("Offline") {
        return false;
    }
    if sync::folder_scope(source, &worktree, repo.sync_revision.as_deref())
        .map_or(true, |scope| recorded_scope != Some(scope.as_str()))
    {
        return true;
    }
    if !inspect_files {
        return false;
    }
    let patterns = exclusions
        .iter()
        .map(|p| Pattern::new(p))
        .collect::<Result<Vec<_>, _>>();
    patterns.map_or(true, |patterns| {
        local_tree(source, &worktree, &patterns)
            .and_then(|tree| sync::has_changes(&tree, source, &worktree))
            .unwrap_or(true)
    })
}

pub(crate) fn check_local_source_needs_backup(
    src: &Path,
    dest: &Path,
    excludes: &[String],
) -> bool {
    let Ok(patterns) = excludes
        .iter()
        .map(|p| Pattern::new(p))
        .collect::<Result<Vec<_>, _>>()
    else {
        return true;
    };
    if check_separate_directories(src, dest).is_err() {
        return true;
    }
    visit_local_source_files(src, dest, &patterns, false, true, |src, meta, dest, _| {
        Ok(file_needs_copy(src, meta, dest, ContentCheck::MetadataOnly))
    })
    .unwrap_or(true)
}

fn visit_local_source_files(
    src_dir: &Path,
    dest_dir: &Path,
    exclude_patterns: &[Pattern],
    verify_dirty: bool,
    validate_destination: bool,
    mut visit: impl FnMut(&Path, &fs::Metadata, &Path, bool) -> Result<bool, String>,
) -> Result<bool, String> {
    let mut cmd = create_silent_command("git");
    cmd.current_dir(src_dir).args([
        "ls-files",
        "-t",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]);
    if verify_dirty {
        cmd.arg("--modified");
    }
    let output = cmd.output().map_err(|e| format!("git ls-files: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let mut errors = Vec::new();
    let root = validate_destination
        .then(|| dest_dir.canonicalize().map_err(|e| e.to_string()))
        .transpose()?;
    let mut checked_dirs = HashSet::new();
    // Git can list the same path as both cached and modified.
    let mut files = HashMap::new();
    for record in output.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let (tag, rest) = record.split_first().unwrap();
        let raw = rest
            .strip_prefix(b" ")
            .ok_or("git ls-files の出力形式が不正です。")?;
        let rel_path = crate::scanner::git_path(raw).ok_or("Git のファイル名を読み取れません。")?;
        *files.entry(rel_path).or_insert(false) |= verify_dirty && matches!(tag, b'C' | b'?');
    }
    for (rel_path, dirty) in files {
        if rel_path.is_absolute()
            || rel_path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            errors.push(format!("invalid relative path: {}", rel_path.display()));
            continue;
        }
        let rel_str = rel_path.to_string_lossy().replace('\\', "/");

        // カスタム除外パターンのチェック
        let is_excluded = exclude_patterns.iter().any(|p| p.matches(&rel_str));
        if is_excluded {
            continue;
        }

        let full_src = src_dir.join(rel_path);
        let full_dest = dest_dir.join(rel_path);

        let src_meta = match fs::metadata(&full_src) {
            Ok(meta) if !meta.is_file() => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue
            }
            Err(e) => {
                errors.push(format!("{}: {e}", full_src.display()));
                continue;
            }
            Ok(meta) => meta,
        };
        let parent = full_dest
            .parent()
            .ok_or("保存先に親フォルダがありません。")?;
        if let Some(root) = root.as_ref().filter(|_| !checked_dirs.contains(parent)) {
            if !resolved_path(parent)
                .map_err(|e| e.to_string())?
                .starts_with(root)
            {
                return Err(format!(
                    "保存先の範囲外を指すフォルダです: {}",
                    parent.display()
                ));
            }
            checked_dirs.insert(parent.to_owned());
        }
        match visit(&full_src, &src_meta, &full_dest, dirty) {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(e) => errors.push(e),
        }
    }

    if errors.is_empty() {
        Ok(false)
    } else {
        Err(format!(
            "{} file(s) could not be copied: {}",
            errors.len(),
            errors.join("; ")
        ))
    }
}

pub fn should_copy_file(src: &Path, dest: &Path) -> bool {
    src.metadata().map_or(true, |meta| {
        file_needs_copy(src, &meta, dest, ContentCheck::AmbiguousTimestamps)
    })
}

pub(crate) fn should_sync_file(src: &Path, dest: &Path) -> bool {
    src.metadata().map_or(true, |meta| {
        file_needs_copy(src, &meta, dest, ContentCheck::MatchingTimestamps)
    })
}

fn file_needs_copy(src: &Path, src_meta: &fs::Metadata, dest: &Path, check: ContentCheck) -> bool {
    let Ok(dest_meta) = fs::symlink_metadata(dest) else {
        return true;
    };
    if !src_meta.is_file() || !dest_meta.is_file() || src_meta.len() != dest_meta.len() {
        return true;
    }
    let (Ok(s), Ok(d)) = (src_meta.modified(), dest_meta.modified()) else {
        return true;
    };
    let dest_nanos = FileTime::from_system_time(d).nanoseconds();
    if s == d {
        // Git の変更情報、引き継ぎ、秒単位の時刻では、メタデータの一致だけに頼らない。
        return (matches!(check, ContentCheck::MatchingTimestamps)
            || dest_nanos == 0 && matches!(check, ContentCheck::AmbiguousTimestamps))
            && !same_file_contents(src, dest).unwrap_or(false);
    }
    let difference = s.duration_since(d).unwrap_or_else(|e| e.duration());
    if difference.as_secs() >= 2 {
        return true;
    }
    // Subsecond digits bound how much rounding the destination could have applied.
    // For example, a time ending in .123 can be rounded to milliseconds at most.
    if dest_nanos != 0 {
        let mut tick_ns = 1_000_000_000u32;
        while !dest_nanos.is_multiple_of(tick_ns) {
            tick_ns /= 10;
        }
        if difference >= std::time::Duration::from_nanos(u64::from(tick_ns)) {
            return true;
        }
    }
    !matches!(check, ContentCheck::MetadataOnly) && !same_file_contents(src, dest).unwrap_or(false)
}

fn same_file_contents(src: &Path, dest: &Path) -> io::Result<bool> {
    use std::io::{BufRead, BufReader};
    let mut a = BufReader::new(fs::File::open(src)?);
    let mut b = BufReader::new(fs::File::open(dest)?);
    loop {
        let left = a.fill_buf()?;
        let right = b.fill_buf()?;
        let count = left.len().min(right.len());
        if count == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        if left[..count] != right[..count] {
            return Ok(false);
        }
        a.consume(count);
        b.consume(count);
    }
}

/// `git bundle create <bundle_path> --all` による Git 履歴バックアップ
fn create_git_bundle(repo_dir: &Path, bundle_path: &Path) -> Result<(), String> {
    let temp_bundle = tempfile::Builder::new()
        .prefix(".bundle-")
        .tempfile_in(bundle_path.parent().unwrap())
        .map_err(|e| e.to_string())?
        .into_temp_path();
    let mut cmd = create_silent_command("git");
    cmd.current_dir(repo_dir).args([
        "bundle",
        "create",
        temp_bundle.to_str().ok_or("無効なバンドル保存先")?,
        "--all",
    ]);

    let output = cmd
        .output()
        .map_err(|e| format!("git bundle コマンド起動エラー: {}", e))?;

    if output.status.success() {
        replace_file_from_temp(&temp_bundle, bundle_path)
    } else {
        let _ = fs::remove_file(&temp_bundle);
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// ローカル無しリポジトリに対する `git clone --mirror` または `git remote update`
fn remote_command(remote_url: &str, token: Option<&str>) -> Command {
    let mut cmd = create_silent_command("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0");

    // GitHub token が提供されている場合、Smart HTTP 用に Basic 認証ヘッダーを付与
    // (GitHub Git HTTP プロトコルは Bearer ではなく Basic <base64("x-access-token:<token>")> を要求)
    if let Some(t) = token {
        let t_clean = t.trim();
        if !t_clean.is_empty() && remote_url.starts_with("https://github.com/") {
            let credentials = format!("x-access-token:{}", t_clean);
            let encoded = base64_encode(credentials.as_bytes());
            cmd.env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraHeader")
                .env(
                    "GIT_CONFIG_VALUE_0",
                    format!("AUTHORIZATION: Basic {encoded}"),
                );
        }
    }

    cmd
}

fn git_output(cmd: &mut Command) -> Result<Vec<u8>, String> {
    let output = cmd.output().map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

fn mirror_extras(
    remote_url: &str,
    mirror: &Path,
    token: Option<&str>,
) -> Result<Vec<(String, String)>, String> {
    let remote = git_output(remote_command(remote_url, token).args([
        "ls-remote",
        "--refs",
        "--",
        remote_url,
    ]))?;
    let remote = std::str::from_utf8(&remote).map_err(|e| e.to_string())?;
    let names: HashSet<_> = remote
        .lines()
        .map(|line| {
            line.split_once('\t')
                .filter(|(oid, name)| {
                    matches!(oid.len(), 40 | 64)
                        && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && name.starts_with("refs/")
                })
                .map(|(_, name)| name)
                .ok_or("リモートの Git 参照一覧を読み取れません。")
        })
        .collect::<Result<_, _>>()?;
    let local = git_output(
        create_silent_command("git")
            .current_dir(mirror)
            .args(["for-each-ref", "--format=%(objectname)%09%(refname)"]),
    )?;
    let local = std::str::from_utf8(&local).map_err(|e| e.to_string())?;
    local
        .lines()
        .map(|line| {
            line.split_once('\t')
                .ok_or_else(|| "Git の参照一覧を読み取れません。".to_string())
        })
        .filter(|row| row.as_ref().map_or(true, |(_, name)| !names.contains(name)))
        .map(|row| row.map(|(oid, name)| (oid.to_owned(), name.to_owned())))
        .collect()
}

fn git_with_input(cmd: &mut Command, input: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        let write = scope.spawn(move || stdin.write_all(input.as_bytes()));
        let output = child.wait_with_output();
        if let Ok(ref output) = output {
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).into_owned());
            }
        }
        write.join().unwrap().map_err(|e| e.to_string())?;
        output.map_err(|e| e.to_string())
    })?;
    debug_assert!(output.status.success());
    Ok(())
}

fn sync_remote_mirror(
    remote_url: &str,
    mirror_dir: &Path,
    token: Option<&str>,
    sync_deletions: bool,
    approval: Option<(&str, &ConfirmSync<'_>)>,
) -> Result<(String, usize), String> {
    let existing = mirror_dir.is_dir();
    if existing && sync::is_link(&fs::symlink_metadata(mirror_dir).map_err(|e| e.to_string())?) {
        return Err("Gitミラーの保存先がリンクです。".into());
    }
    let extras = if existing && sync_deletions {
        mirror_extras(remote_url, mirror_dir, token)?
    } else {
        Vec::new()
    };
    if let Some((name, confirm)) = approval.filter(|_| sync_deletions) {
        confirm(sync::SyncPreview {
            name: name.to_owned(),
            destination: mirror_dir.display().to_string(),
            items: extras.iter().map(|(_, name)| name.clone()).collect(),
        })?;
    }
    let mut cmd = remote_command(remote_url, token);
    if existing {
        git_output(cmd.current_dir(mirror_dir).args([
            "fetch",
            "--atomic",
            "--no-prune",
            "--no-prune-tags",
            "--no-tags",
            "--",
            remote_url,
            "+refs/*:refs/*",
        ]))?;
        if !extras.is_empty() {
            if mirror_extras(remote_url, mirror_dir, token)? != extras {
                return Err(
                    "Git参照が変わったため、退避を中止しました。再実行してください。".into(),
                );
            }
            let retired = sync::retirement_folder(mirror_dir)?;
            let refs: String = extras.iter().map(|(_, name)| format!("{name}\n")).collect();
            git_with_input(
                create_silent_command("git")
                    .current_dir(mirror_dir)
                    .args(["bundle", "create"])
                    .arg(retired.path().join("retired.bundle"))
                    .arg("--stdin"),
                &refs,
            )?;
            let retired = crate::retention::keep_archive(retired)?;
            let deletes: String = extras
                .iter()
                .map(|(oid, name)| format!("delete {name} {oid}\n"))
                .collect();
            git_with_input(
                create_silent_command("git").current_dir(mirror_dir).args([
                    "update-ref",
                    "--no-deref",
                    "--stdin",
                ]),
                &deletes,
            )
            .map_err(|e| format!("{e} 退避先: {}", retired.display()))?;
            return Ok((
                format!(
                    "Git参照 {}件を退避しました。 退避先: {}",
                    extras.len(),
                    retired.display()
                ),
                extras.len(),
            ));
        }
    } else {
        let parent = mirror_dir.parent().ok_or("ミラーの保存先が無効です。")?;
        let partial_dir = tempfile::Builder::new()
            .prefix(".mirror-")
            .tempdir_in(parent)
            .map_err(|e| e.to_string())?;
        cmd.args(["clone", "--mirror", "--", remote_url])
            .arg(partial_dir.path());
        let output = cmd
            .output()
            .map_err(|e| format!("git clone --mirror エラー: {}", e))?;
        if output.status.success() {
            if let Err(e) = fs::rename(partial_dir.path(), mirror_dir) {
                let _ = remove_dir_all_safely(partial_dir.path());
                return Err(format!("mirror replacement failed: {e}"));
            }
        } else {
            let _ = remove_dir_all_safely(partial_dir.path());
            return Err(String::from_utf8_lossy(&output.stderr).to_string());
        }
    }
    Ok((String::new(), 0))
}

/// カスタムターゲットの保存先ディレクトリを決定
/// 個別保存先が指定されている場合はそれを優先
/// - フォルダの場合: <custom_destination>/<target.name>
/// - 単一ファイルの場合: <custom_destination>
///
/// 個別保存先がない場合は共通保存先を使用: <global_backup_dest>/Files/<category>/<target.name>
pub fn resolve_custom_target_dest_root(
    target: &CustomBackupTarget,
    global_backup_dest: &str,
) -> Option<PathBuf> {
    if !valid_file_name(&target.name)
        || !valid_file_name(&target.category)
        || target
            .destination_folder
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .is_some_and(|s| !valid_file_name(s))
    {
        return None;
    }
    if let Some(ref custom) = target.custom_destination {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = Path::new(trimmed);
            return if target.is_directory {
                Some(p.join(&target.name))
            } else {
                Some(
                    target
                        .destination_folder
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|folder| p.join(folder))
                        .unwrap_or_else(|| p.to_path_buf()),
                )
            };
        }
    }

    let global_trimmed = global_backup_dest.trim();
    if !global_trimmed.is_empty() {
        let p = Path::new(global_trimmed)
            .join("Files")
            .join(&target.category)
            .join(
                target
                    .destination_folder
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&target.name),
            );
        return Some(p);
    }

    None
}

pub(crate) fn valid_file_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
    !reserved
        && !name.trim().is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && !name.chars().any(char::is_control)
}

/// Resolve existing ancestors (including junctions) before appending new directories.
pub(crate) fn resolved_path(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let name = path.file_name().ok_or(e)?;
            Ok(resolved_path(parent)?.join(name))
        }
        result => result,
    }
}

pub(crate) fn check_separate_directories(source: &Path, destination: &Path) -> io::Result<()> {
    let source = source.canonicalize()?;
    let destination = resolved_path(destination)?;
    if destination.starts_with(&source) || source.starts_with(&destination) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "コピー元と保存先のフォルダが重なっています。",
        ));
    }
    Ok(())
}

// Returns early when the visitor finds a difference during a status check.
fn visit_custom_files(
    target: &CustomBackupTarget,
    dest_root: &Path,
    global_excludes: &[String],
    mut visit: impl FnMut(&Path, &Path, bool) -> Result<bool, String>,
) -> Result<bool, String> {
    let src = Path::new(&target.path);
    if !target.is_directory {
        let sources = if target.source_paths.is_empty() {
            std::slice::from_ref(&target.path)
        } else {
            &target.source_paths
        };
        let mut pairs = Vec::with_capacity(sources.len());
        let mut names = HashSet::new();
        let mut inputs = HashSet::new();
        for (i, source) in sources.iter().enumerate() {
            let source = Path::new(source);
            if !source.is_file() {
                return Err(format!("ファイルを読み込めません: {}", source.display()));
            }
            let name = target
                .source_names
                .get(i)
                .filter(|s| !s.trim().is_empty())
                .map(String::as_str)
                .or_else(|| source.file_name()?.to_str())
                .unwrap_or("");
            if !valid_file_name(name) || !names.insert(name.to_lowercase()) {
                return Err(format!("無効または重複している保存ファイル名: {name}"));
            }
            inputs.insert(source.canonicalize().map_err(|e| e.to_string())?);
            pairs.push((source, dest_root.join(name)));
        }
        for (_, dest) in &pairs {
            if inputs.contains(&resolved_path(dest).map_err(|e| e.to_string())?) {
                return Err(format!(
                    "コピー元と保存先が重なっています: {}",
                    dest.display()
                ));
            }
        }
        for (src, dest) in pairs {
            if visit(src, &dest, false)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }

    if !src.is_dir() {
        return Err(format!("フォルダを読み込めません: {}", src.display()));
    }
    check_separate_directories(src, dest_root).map_err(|e| e.to_string())?;
    let patterns = global_excludes
        .iter()
        .chain(&target.custom_excludes)
        .map(|p| Pattern::new(p).map_err(|e| format!("無効な除外パターン {p}: {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    let mut walker = WalkDir::new(src).into_iter();
    while let Some(entry) = walker.next() {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let rel = path.strip_prefix(src).map_err(|e| e.to_string())?;
        let dir = entry.file_type().is_dir();
        if entry.depth() > 0 {
            let name = entry.file_name().to_string_lossy();
            let rel_name = rel.to_string_lossy().replace('\\', "/");
            let skip_dir = dir
                && [
                    ".git",
                    "node_modules",
                    "target",
                    ".venv",
                    "venv",
                    "vendor",
                    ".cargo",
                    "$recycle.bin",
                    "system volume information",
                ]
                .iter()
                .any(|v| name.eq_ignore_ascii_case(v));
            if skip_dir
                || patterns
                    .iter()
                    .any(|p| p.matches(&rel_name) || (dir && p.matches(&format!("{rel_name}/"))))
            {
                if dir {
                    walker.skip_current_dir();
                }
                continue;
            }
        }
        // Preserve the existing behavior for file symlinks. Never descend into directory links.
        if !dir && !entry.file_type().is_file() && !path.is_file() {
            continue;
        }
        let dest = dest_root.join(rel);
        if dir && fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!("保存先がリンクです: {}", dest.display()));
        }
        if visit(path, &dest, dir)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
fn perform_backup_custom_target_with_progress<F>(
    target: &mut CustomBackupTarget,
    backup_dest: &str,
    global_excludes: &[String],
    on_step: F,
) -> BackupResult
where
    F: FnMut(&str, usize, usize, usize, u64),
{
    backup_custom_target(target, backup_dest, global_excludes, &|_| Ok(()), on_step)
}

fn custom_tree(
    target: &CustomBackupTarget,
    dest: &Path,
    excludes: &[String],
) -> Result<Tree, String> {
    let mut tree = Tree::new();
    visit_custom_files(target, dest, excludes, |source, path, dir| {
        let relative = path.strip_prefix(dest).map_err(|e| e.to_string())?;
        if !relative.as_os_str().is_empty() {
            let entry = if dir {
                if sync::is_link(&fs::symlink_metadata(source).map_err(|e| e.to_string())?) {
                    return Err(format!(
                        "コピー元のフォルダがリンクです: {}",
                        source.display()
                    ));
                }
                Entry::Directory
            } else {
                Entry::file(&fs::metadata(source).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?
            };
            tree.insert(relative.to_owned(), entry);
        }
        Ok(false)
    })?;
    Ok(tree)
}

pub(crate) fn backup_custom_target<F>(
    target: &mut CustomBackupTarget,
    backup_dest: &str,
    global_excludes: &[String],
    confirm: &ConfirmSync<'_>,
    mut on_step: F,
) -> BackupResult
where
    F: FnMut(&str, usize, usize, usize, u64),
{
    let mut result = BackupResult {
        repo_name: target.name.clone(),
        timestamp: Local::now().to_rfc3339(),
        target_type: "CustomTarget".to_string(),
        ..Default::default()
    };
    let base = target
        .custom_destination
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(backup_dest.trim());
    let Some(dest_root) = resolve_custom_target_dest_root(target, backup_dest) else {
        result.message = "保存先または保存名が無効です。".into();
        return result;
    };
    if !Path::new(base).is_dir() {
        result.message = format!("保存先ディレクトリ ({base}) にアクセスできません。");
        return result;
    }
    on_step("差分検査中...", 0, 0, 0, 0);
    let mut created_directory = false;
    let outcome = if target.is_directory && target.sync_deletions {
        let folder = FolderSync {
            name: &target.name,
            source: Path::new(&target.path),
            destination: &dest_root,
            previous_scope: target.sync_scope.as_deref(),
            confirm,
            revision: None,
        };
        folder
            .run(|| custom_tree(target, &dest_root, global_excludes), |_| {})
            .map(|sync| {
                created_directory =
                    sync.changed || target.sync_scope.as_deref() != Some(&sync.scope);
                result.message = sync_message(&sync);
                result.files_checked = sync.stats.checked;
                result.files_skipped = sync.stats.skipped;
                result.source_files_copied = sync.stats.copied;
                result.bytes_transferred = sync.stats.bytes;
                result.retired_entries = sync.retired;
                target.sync_scope = Some(sync.scope);
            })
    } else {
        target.sync_scope = None;
        visit_custom_files(target, &dest_root, global_excludes, |src, dest, dir| {
            if dir {
                if !dest.is_dir() {
                    fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
                    created_directory = true;
                }
            } else {
                result.files_checked += 1;
                if should_copy_file(src, dest) {
                    let bytes = copy_file_safely(src, dest)
                        .map_err(|e| format!("{}: {e}", src.display()))?;
                    result.source_files_copied += 1;
                    result.bytes_transferred += bytes;
                } else {
                    result.files_skipped += 1;
                }
                if result.files_checked.is_multiple_of(50) {
                    on_step(
                        "差分検査中...",
                        result.files_checked,
                        result.files_skipped,
                        result.source_files_copied,
                        result.bytes_transferred,
                    );
                }
            }
            Ok(false)
        })
        .map(|_| ())
    };

    match outcome {
        Ok(_) => {
            result.success = true;
            result.skipped = !created_directory && result.source_files_copied == 0;
            if result.message.is_empty() {
                result.message = format!(
                    "差分検査完了: {}件検査、{}件コピー、{}件スキップ",
                    result.files_checked, result.source_files_copied, result.files_skipped
                );
            }
            if !result.skipped || target.last_backup.is_none() {
                target.last_backup = Some(result.timestamp.clone());
                target.last_copied_files = result.source_files_copied;
                target.last_total_files = result.files_checked;
                target.last_bytes_copied = result.bytes_transferred;
            }
            target.needs_backup = false;
            let path = if target.is_directory || !target.source_paths.is_empty() {
                dest_root
            } else {
                dest_root.join(Path::new(&target.path).file_name().unwrap_or_default())
            };
            target.backup_path = Some(path.to_string_lossy().into_owned());
        }
        Err(message) => {
            if message == sync::CANCELLED {
                result.cancelled = true;
                result.message = message;
                return result;
            }
            result.message = message;
            target.needs_backup = true;
        }
    }
    let status = if result.skipped {
        "Skipped"
    } else if result.success {
        "Success"
    } else {
        "Failed"
    };
    target.last_status = Some(status.to_owned());
    let logs_root = if Path::new(backup_dest).is_dir() {
        backup_dest
    } else {
        base
    };
    let logs = Path::new(logs_root).join("Logs");
    let log_line = format!(
        "[{}] Target: {}, Type: CustomTarget, Category: {}, Status: {}, Checked: {}, Skipped: {}, Copied: {}, Bytes: {}, Message: {}\n",
        result.timestamp, target.name, target.category, status.to_uppercase(), result.files_checked,
        result.files_skipped, result.source_files_copied, result.bytes_transferred, result.message);
    let _ = fs::create_dir_all(&logs)
        .and_then(|_| {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(logs.join(format!("backup_{}.log", Local::now().format("%Y%m%d"))))
        })
        .and_then(|mut f| std::io::Write::write_all(&mut f, log_line.as_bytes()));
    result
}

/// カスタムターゲットに変更があるか (要バックアップか) を高速判定
pub fn check_custom_target_needs_backup(
    target: &CustomBackupTarget,
    backup_dest: &str,
    global_excludes: &[String],
) -> bool {
    let Some(dest) = resolve_custom_target_dest_root(target, backup_dest) else {
        return true;
    };
    if target.is_directory && target.sync_deletions {
        let source = Path::new(&target.path);
        return sync::folder_scope(source, &dest, None).map_or(true, |scope| {
            target.sync_scope.as_deref() != Some(scope.as_str())
                || custom_tree(target, &dest, global_excludes)
                    .and_then(|tree| sync::has_changes(&tree, source, &dest))
                    .unwrap_or(true)
        });
    }
    visit_custom_files(target, &dest, global_excludes, |src, dest, dir| {
        Ok(if dir {
            !dest.is_dir()
        } else {
            src.metadata().map_or(true, |meta| {
                file_needs_copy(src, &meta, dest, ContentCheck::MetadataOnly)
            })
        })
    })
    .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    #[test]
    fn test_differential_copy_skips_unchanged_files() {
        let temp_dir = std::env::temp_dir().join(format!(
            "repoharbor_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src_dir = temp_dir.join("source");
        let backup_dest = temp_dir.join("backup");

        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&backup_dest).unwrap();

        // 3つのソースファイルを作成
        let file1 = src_dir.join("doc1.txt");
        let file2 = src_dir.join("doc2.txt");
        let sub_dir = src_dir.join("sub");
        fs::create_dir_all(&sub_dir).unwrap();
        let file3 = sub_dir.join("nested.txt");

        File::create(&file1)
            .unwrap()
            .write_all(b"Hello RepoHarbor 1")
            .unwrap();
        File::create(&file2)
            .unwrap()
            .write_all(b"Hello RepoHarbor 2")
            .unwrap();
        File::create(&file3)
            .unwrap()
            .write_all(b"Hello Nested 3")
            .unwrap();

        let mut target = CustomBackupTarget {
            id: "test-target-1".to_string(),
            name: "TestDocs".to_string(),
            path: src_dir.to_string_lossy().to_string(),
            is_directory: true,
            sync_deletions: false,
            sync_scope: None,
            category: "Documents".to_string(),
            description: None,
            enabled: true,
            custom_excludes: Vec::new(),
            last_backup: None,
            last_status: None,
            last_copied_files: 0,
            last_total_files: 0,
            last_bytes_copied: 0,
            needs_backup: true,
            backup_path: None,
            custom_destination: None,
            source_paths: Vec::new(),
            source_names: Vec::new(),
            destination_folder: None,
        };

        // 1. 初回バックアップ: 3件すべてコピーされること
        let res1 = perform_backup_custom_target_with_progress(
            &mut target,
            &backup_dest.to_string_lossy(),
            &[],
            |_, _, _, _, _| {},
        );

        assert!(res1.success);
        assert!(!res1.skipped);
        assert_eq!(res1.source_files_copied, 3);
        assert_eq!(res1.files_checked, 3);
        assert_eq!(res1.files_skipped, 0);

        // 2. 変更なし状態での2回目バックアップ: 全件スキップされること
        let res2 = perform_backup_custom_target_with_progress(
            &mut target,
            &backup_dest.to_string_lossy(),
            &[],
            |_, _, _, _, _| {},
        );

        assert!(res2.success);
        assert!(res2.skipped);
        assert_eq!(res2.source_files_copied, 0);
        assert_eq!(res2.bytes_transferred, 0);
        assert_eq!(res2.files_checked, 3);
        assert_eq!(res2.files_skipped, 3);

        // 3. 1ファイルのみ変更して3回目バックアップ: 1件のみ差分コピーされ、他2件はスキップされること
        // 確実に mtime が進むよう少し待機して追記
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut f1 = fs::OpenOptions::new().append(true).open(&file1).unwrap();
        f1.write_all(b" - Updated content!").unwrap();
        drop(f1);

        let res3 = perform_backup_custom_target_with_progress(
            &mut target,
            &backup_dest.to_string_lossy(),
            &[],
            |_, _, _, _, _| {},
        );

        assert!(res3.success);
        assert!(!res3.skipped);
        assert_eq!(
            res3.source_files_copied, 1,
            "変更された1件のみがコピーされること"
        );
        assert_eq!(res3.files_skipped, 2, "変更のない2件はスキップされること");

        // クリーンアップ
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn test_single_file_differential_backup() {
        let temp_dir = std::env::temp_dir().join(format!(
            "repoharbor_test_file_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src_file = temp_dir.join("important.env");
        let backup_dest = temp_dir.join("backup");

        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&backup_dest).unwrap();

        File::create(&src_file)
            .unwrap()
            .write_all(b"SECRET_KEY=12345")
            .unwrap();

        let mut target = CustomBackupTarget {
            id: "test-single-file".to_string(),
            name: "ImportantConfig".to_string(),
            path: src_file.to_string_lossy().to_string(),
            is_directory: false,
            sync_deletions: false,
            sync_scope: None,
            category: "Configs".to_string(),
            description: None,
            enabled: true,
            custom_excludes: Vec::new(),
            last_backup: None,
            last_status: None,
            last_copied_files: 0,
            last_total_files: 0,
            last_bytes_copied: 0,
            needs_backup: true,
            backup_path: None,
            custom_destination: None,
            source_paths: Vec::new(),
            source_names: Vec::new(),
            destination_folder: None,
        };

        // 初回: コピーされる
        let res1 = perform_backup_custom_target_with_progress(
            &mut target,
            &backup_dest.to_string_lossy(),
            &[],
            |_, _, _, _, _| {},
        );
        assert!(res1.success);
        assert_eq!(res1.source_files_copied, 1);

        // 2回目: 変更なしのためスキップ
        let res2 = perform_backup_custom_target_with_progress(
            &mut target,
            &backup_dest.to_string_lossy(),
            &[],
            |_, _, _, _, _| {},
        );
        assert!(res2.success);
        assert!(res2.skipped);
        assert_eq!(res2.source_files_copied, 0);
        assert_eq!(res2.files_skipped, 1);

        // クリーンアップ
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn test_custom_target_with_explicit_destination() {
        let temp_dir = std::env::temp_dir().join(format!(
            "repoharbor_test_custom_dest_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src_dir = temp_dir.join("work_docs");
        let dedicated_dest = temp_dir.join("my_dedicated_usb_drive");

        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dedicated_dest).unwrap();

        let doc1 = src_dir.join("contract.pdf");
        File::create(&doc1)
            .unwrap()
            .write_all(b"CONFIDENTIAL CONTRACT DATA")
            .unwrap();

        let mut target = CustomBackupTarget {
            id: "test-target-dedicated".to_string(),
            name: "WorkContracts".to_string(),
            path: src_dir.to_string_lossy().to_string(),
            is_directory: true,
            category: "Documents".to_string(),
            description: Some("保存先を個別ドライブに指定したテスト".to_string()),
            sync_deletions: false,
            sync_scope: None,
            enabled: true,
            custom_excludes: Vec::new(),
            last_backup: None,
            last_status: None,
            last_copied_files: 0,
            last_total_files: 0,
            last_bytes_copied: 0,
            needs_backup: true,
            backup_path: None,
            custom_destination: Some(dedicated_dest.to_string_lossy().to_string()),
            source_paths: Vec::new(),
            source_names: Vec::new(),
            destination_folder: None,
        };

        // グローバル保存先はあえて空文字列（または無関係なパス）を渡す
        let res = perform_backup_custom_target_with_progress(
            &mut target,
            "", // グローバル保存先未設定でも個別保存先があれば動作
            &[],
            |_, _, _, _, _| {},
        );

        assert!(res.success);
        assert_eq!(res.source_files_copied, 1);

        // 指定した個別フォルダ配下にサブフォルダとして生成されていることを検証
        let expected_saved_file = dedicated_dest.join("WorkContracts").join("contract.pdf");
        assert!(
            expected_saved_file.exists(),
            "指定した個別フォルダ内にファイルが保存されていること"
        );

        // 差分確認: 変更がなければ needs_backup は false
        let needs_more = check_custom_target_needs_backup(&target, "", &[]);
        assert!(
            !needs_more,
            "最新状態のためバックアップ不要と判定されること"
        );

        // クリーンアップ
        let _ = fs::remove_dir_all(temp_dir);
    }

    fn custom_folder(src: &Path) -> CustomBackupTarget {
        serde_json::from_value(serde_json::json!({
            "id": "folder", "name": "docs", "path": src, "isDirectory": true
        }))
        .unwrap()
    }

    #[test]
    fn safely_replaces_readonly_files_and_keeps_old_copy_on_error() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        let dest = temp.path().join("copy");
        fs::write(&dest, b"old").unwrap();
        fs::write(&src, b"updated").unwrap();
        for path in [&src, &dest] {
            let mut perms = path.metadata().unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(path, perms).unwrap();
        }
        assert_eq!(copy_file_safely(&src, &dest).unwrap(), 7);
        assert!(copy_file_safely(&temp.path().join("absent"), &dest).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"updated");
        assert_eq!(temp.path().read_dir().unwrap().count(), 2);
        remove_file_safely(&src).unwrap();
        remove_file_safely(&dest).unwrap();
    }

    #[test]
    fn detects_equal_length_edits_and_rounded_timestamps_in_both_directions() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        let dest = temp.path().join("copy");
        fs::write(&src, b"abc").unwrap();
        fs::write(&dest, b"123").unwrap();
        let precise = FileTime::from_unix_time(30, 123_456_700);
        set_file_mtime(&src, precise).unwrap();
        set_file_mtime(&dest, precise).unwrap();
        assert!(!should_copy_file(&src, &dest));
        for (s, d) in [(30, 30), (30, 31), (31, 30), (10, 30)] {
            set_file_mtime(&src, FileTime::from_unix_time(s, 0)).unwrap();
            set_file_mtime(&dest, FileTime::from_unix_time(d, 0)).unwrap();
            assert!(should_copy_file(&src, &dest), "{s} / {d}");
        }
        fs::write(&dest, b"abc").unwrap();
        set_file_mtime(&dest, FileTime::from_unix_time(11, 0)).unwrap();
        assert!(!should_copy_file(&src, &dest));
        set_file_mtime(&dest, precise).unwrap();
        set_file_mtime(&src, FileTime::from_unix_time(30, 323_456_700)).unwrap();
        assert!(should_copy_file(&src, &dest));
        // Identical bytes on a destination that rounded .3234567 to .323.
        set_file_mtime(&dest, FileTime::from_unix_time(30, 323_000_000)).unwrap();
        assert!(!should_copy_file(&src, &dest));
    }

    #[test]
    fn custom_backup_rejects_nested_destinations_and_reports_missing_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let mut target = custom_folder(temp.path());
        target.custom_destination = Some(temp.path().to_str().unwrap().into());
        let result =
            perform_backup_custom_target_with_progress(&mut target, "", &[], |_, _, _, _, _| {});
        assert!(!result.success);
        assert!(!temp.path().join("docs").exists());
        let src = temp.path().join("a");
        fs::write(&src, "a").unwrap();
        target.is_directory = false;
        target.source_paths = vec![
            src.to_str().unwrap().into(),
            temp.path().join("missing").to_str().unwrap().into(),
        ];
        target.destination_folder = Some("out".into());
        assert!(check_custom_target_needs_backup(&target, "", &[]));
        assert!(
            !perform_backup_custom_target_with_progress(&mut target, "", &[], |_, _, _, _, _| {})
                .success
        );
        assert!(!temp.path().join("out/a").exists());
        target.source_paths.pop();
        target.source_names = vec!["../a".into()];
        assert!(
            !perform_backup_custom_target_with_progress(&mut target, "", &[], |_, _, _, _, _| {})
                .success
        );
    }

    #[test]
    fn custom_sync_reviews_before_retiring_and_detects_deletion_only_changes() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&base).unwrap();
        fs::write(source.join("changed"), b"new").unwrap();
        let mut target = custom_folder(&source);
        let base = base.to_str().unwrap();
        let dest = resolve_custom_target_dest_root(&target, base).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("changed"), b"old").unwrap();
        fs::write(dest.join("stale"), b"previous copy").unwrap();
        assert!(
            perform_backup_custom_target_with_progress(&mut target, base, &[], |_, _, _, _, _| {})
                .success
        );
        assert!(dest.join("stale").is_file());

        target.sync_deletions = true;
        let cancelled = backup_custom_target(
            &mut target,
            base,
            &[],
            &|plan| {
                assert_eq!(plan.items, ["stale"]);
                Err(sync::CANCELLED.into())
            },
            |_, _, _, _, _| {},
        );
        assert!(cancelled.cancelled);
        assert!(dest.join("stale").is_file());
        assert!(target.sync_scope.is_none());

        let first = backup_custom_target(
            &mut target,
            base,
            &[],
            &|plan| {
                assert_eq!(plan.items, ["stale"]);
                Ok(())
            },
            |_, _, _, _, _| {},
        );
        assert!(first.success, "{}", first.message);
        assert_eq!(first.retired_entries, 1);
        assert!(!dest.join("stale").exists());
        let retired = sync::retirement_parent(&dest).unwrap();
        let archive = fs::read_dir(retired)
            .unwrap()
            .find(|entry| entry.as_ref().unwrap().file_type().unwrap().is_dir())
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read(archive.join("stale")).unwrap(), b"previous copy");
        fs::remove_file(source.join("changed")).unwrap();
        assert!(check_custom_target_needs_backup(&target, base, &[]));
        let second = backup_custom_target(
            &mut target,
            base,
            &[],
            &|_| panic!("already confirmed"),
            |_, _, _, _, _| {},
        );
        assert!(second.success && !second.skipped, "{}", second.message);
        assert_eq!(second.retired_entries, 1);
        assert!(!dest.join("changed").exists());
        assert!(!check_custom_target_needs_backup(&target, base, &[]));
    }

    #[test]
    fn custom_sync_rechecks_the_source_and_can_replace_a_file_with_a_directory() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir_all(source.join("shape")).unwrap();
        fs::write(source.join("shape/inside"), b"nested").unwrap();
        fs::create_dir(&base).unwrap();
        let mut target = custom_folder(&source);
        target.sync_deletions = true;
        let base = base.to_str().unwrap();
        let dest = resolve_custom_target_dest_root(&target, base).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("shape"), b"old shape").unwrap();
        fs::write(dest.join("only-in-backup"), b"old data").unwrap();
        let unstable = backup_custom_target(
            &mut target,
            base,
            &[],
            &|_| {
                fs::write(source.join("new-file"), b"appeared").unwrap();
                Ok(())
            },
            |_, _, _, _, _| {},
        );
        assert!(!unstable.success);
        assert!(dest.join("only-in-backup").is_file());
        assert!(dest.join("shape").is_file());

        let retry =
            perform_backup_custom_target_with_progress(&mut target, base, &[], |_, _, _, _, _| {});
        assert!(retry.success, "{}", retry.message);
        assert_eq!(fs::read(dest.join("shape/inside")).unwrap(), b"nested");
        assert!(!dest.join("only-in-backup").exists());
    }

    #[test]
    fn backup_preserves_empty_directories_and_prunes_exclusions() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        let dest = temp.path().join("backup");
        fs::create_dir_all(src.join("nested/empty")).unwrap();
        let file = src.join("nested/file.txt");
        let mtime = FileTime::from_unix_time(1_700_000_000, 123_456_700);
        fs::write(&file, b"old").unwrap();
        set_file_mtime(&file, mtime).unwrap();
        fs::create_dir_all(src.join("build")).unwrap();
        fs::write(src.join("build/ignored"), "ignored").unwrap();
        fs::create_dir(&dest).unwrap();
        let mut target = custom_folder(&src);
        let global = dest.to_str().unwrap();
        let excludes = vec!["build/**".into()];
        let result = perform_backup_custom_target_with_progress(
            &mut target,
            global,
            &excludes,
            |_, _, _, _, _| {},
        );
        assert!(result.success, "{}", result.message);
        let copy = resolve_custom_target_dest_root(&target, global).unwrap();
        assert!(copy.join("nested/empty").is_dir());
        assert!(!copy.join("build").exists());
        assert!(!check_custom_target_needs_backup(
            &target, global, &excludes
        ));

        fs::write(&file, b"new").unwrap();
        let updated = FileTime::from_unix_time(1_700_000_000, 323_456_700);
        set_file_mtime(&file, updated).unwrap();
        assert!(check_custom_target_needs_backup(&target, global, &excludes));
        let result = perform_backup_custom_target_with_progress(
            &mut target,
            global,
            &excludes,
            |_, _, _, _, _| {},
        );
        assert!(result.success, "{}", result.message);
        assert_eq!(result.source_files_copied, 1);
        assert_eq!(fs::read(copy.join("nested/file.txt")).unwrap(), b"new");
        assert_eq!(
            FileTime::from_last_modification_time(
                &copy.join("nested/file.txt").metadata().unwrap()
            ),
            updated
        );

        fs::create_dir(src.join("nested/added")).unwrap();
        assert!(check_custom_target_needs_backup(&target, global, &excludes));
        let result = perform_backup_custom_target_with_progress(
            &mut target,
            global,
            &excludes,
            |_, _, _, _, _| {},
        );
        assert!(result.success, "{}", result.message);
        assert!(!result.skipped);
        assert_eq!(result.source_files_copied, 0);
        assert!(copy.join("nested/added").is_dir());
        assert!(!check_custom_target_needs_backup(
            &target, global, &excludes
        ));
    }

    #[test]
    fn backup_rechecks_git_state_and_repairs_missing_history() {
        use crate::matcher::{match_repositories, output_paths};
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("work");
        let dest = temp.path().join("backup");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        let git = |args: &[&str]| {
            let output = create_silent_command("git")
                .current_dir(&src)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--quiet"]);
        let dest_str = dest.to_str().unwrap();
        let mut state = BackupStateMap::new();
        let current = |state: &BackupStateMap| {
            match_repositories(
                &[],
                &[inspect_git_repository(&src).unwrap()],
                state,
                Some(dest_str),
            )
            .pop()
            .unwrap()
        };
        let empty = perform_backup_single(&current(&state), dest_str, &[], None, &mut state);
        assert!(empty.success, "{}", empty.message);
        assert!(!empty.bundle_created);
        assert!(!current(&state).needs_backup);
        fs::write(src.join("資料.txt"), b"one").unwrap();
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "initial"]);
        let repo = current(&state);
        let first = perform_backup_single(&repo, dest_str, &[], None, &mut state);
        assert!(first.success, "{}", first.message);
        assert!(first.bundle_created);
        let (copy, bundle) = output_paths(&repo, &dest, state.get(&repo.id)).unwrap();
        git(&["bundle", "verify", bundle.to_str().unwrap()]);
        let old = current(&state);
        assert!(!old.needs_backup);
        let file = src.join("資料.txt");
        let mtime = FileTime::from_unix_time(1_700_000_000, 123_456_700);
        // A timestamp-only change leaves Git clean but still needs to reach the copy.
        set_file_mtime(&file, mtime).unwrap();
        assert_eq!(
            inspect_git_repository(&src).unwrap().worktree_version,
            state[&old.id].worktree_version
        );
        assert!(current(&state).needs_backup);
        let touched = perform_backup_single(&old, dest_str, &[], None, &mut state);
        assert!(touched.success, "{}", touched.message);
        assert_eq!(touched.source_files_copied, 1);
        assert_eq!(
            FileTime::from_last_modification_time(&copy.join("資料.txt").metadata().unwrap()),
            mtime
        );
        fs::write(&file, b"different").unwrap();
        set_file_mtime(&file, mtime).unwrap();
        fs::create_dir(src.join("sub")).unwrap();
        fs::write(src.join("sub/new file.txt"), b"new").unwrap();
        assert!(current(&state).needs_backup);
        let dirty = perform_backup_single(&old, dest_str, &[], None, &mut state);
        assert!(dirty.success, "{}", dirty.message);
        assert_eq!(dirty.source_files_copied, 2);
        assert!(!dirty.bundle_created);
        assert_eq!(fs::read(copy.join("資料.txt")).unwrap(), b"different");
        assert!(!current(&state).needs_backup);
        let repeat = perform_backup_single(&old, dest_str, &[], None, &mut state);
        assert!(repeat.skipped);

        fs::write(&file, b"revisions").unwrap();
        set_file_mtime(&file, FileTime::from_unix_time(1_699_999_999, 123_456_700)).unwrap();
        assert!(current(&state).needs_backup);
        let result = perform_backup_single(&old, dest_str, &[], None, &mut state);
        assert!(result.success, "{}", result.message);
        assert_eq!(result.source_files_copied, 1);
        assert_eq!(fs::read(copy.join("資料.txt")).unwrap(), b"revisions");
        assert!(!current(&state).needs_backup);

        git(&["restore", "資料.txt"]);
        assert!(current(&state).needs_backup);
        git(&["tag", "v1"]);
        assert!(perform_backup_single(&old, dest_str, &[], None, &mut state).bundle_created);
        fs::remove_file(&bundle).unwrap();
        assert!(current(&state).needs_backup);
        assert!(perform_backup_single(&old, dest_str, &[], None, &mut state).bundle_created);
        git(&["bundle", "verify", bundle.to_str().unwrap()]);

        fs::remove_file(&file).unwrap();
        let mut preserve = current(&state);
        preserve.sync_deletions = false;
        let preserved = perform_backup_single(&preserve, dest_str, &[], None, &mut state);
        assert!(preserved.success);
        assert!(copy.join("資料.txt").is_file());
        let synced = current(&state);
        assert!(synced.remote_url.is_none());
        assert!(synced.sync_deletions);
        let synced = perform_backup_single_with_progress(
            &synced,
            dest_str,
            &[],
            None,
            &mut state,
            &|plan| {
                assert_eq!(plan.items, ["資料.txt"]);
                Ok(())
            },
            |_, _, _, _, _| {},
        );
        assert!(synced.success, "{}", synced.message);
        assert_eq!(synced.retired_entries, 1);
        assert!(!copy.join("資料.txt").exists());
        git(&["bundle", "verify", bundle.to_str().unwrap()]);
    }

    #[test]
    fn relocated_repository_keeps_its_files_and_bundle_after_restart() {
        use crate::matcher::match_repositories;
        use crate::models::BackupChoice;
        use crate::repo_storage::{available_backups, recorded_folder};

        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("BookWeave");
        let moved = temp.path().join("renamed");
        let dest = temp.path().join("backup");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&dest).unwrap();
        let git = |path: &Path, args: &[&str]| {
            let output = create_silent_command("git")
                .current_dir(path)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&old, &["init", "-q"]);
        git(
            &old,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:books/bookweave.git",
            ],
        );
        fs::write(old.join("book.txt"), b"one").unwrap();
        git(&old, &["add", "."]);
        git(&old, &["commit", "-qm", "first"]);
        let dest_str = dest.to_str().unwrap();
        let current = |path: &Path, state: &BackupStateMap| {
            match_repositories(
                &[],
                &[inspect_git_repository(path).unwrap()],
                state,
                Some(dest_str),
            )
            .pop()
            .unwrap()
        };
        let mut state = BackupStateMap::new();
        let original = current(&old, &state);
        assert!(perform_backup_single(&original, dest_str, &[], None, &mut state).success);
        let folder = recorded_folder(&state[&original.id]).unwrap().to_owned();
        let (copy, bundle) = output_paths(&original, &dest, state.get(&original.id)).unwrap();
        state = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        fs::rename(&old, &moved).unwrap();
        fs::write(moved.join("book.txt"), b"two").unwrap();
        git(&moved, &["commit", "-qam", "second"]);
        // Copies from another PC can have identical sizes and preserved timestamps.
        let stamp = FileTime::from_unix_time(1_750_000_000, 500_000_000);
        set_file_mtime(copy.join("book.txt"), stamp).unwrap();
        set_file_mtime(moved.join("book.txt"), stamp).unwrap();
        let local = inspect_git_repository(&moved).unwrap();
        let repo = current(&moved, &state);
        let options = available_backups(&state, &[local]);
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].suggested_for, vec![repo.id.clone()]);
        assert!(bind_backup(&repo, &mut state, &options, None).is_err());
        assert!(state.contains_key(&original.id));
        bind_backup(
            &repo,
            &mut state,
            &options,
            Some(&BackupChoice::Existing {
                folder: folder.clone(),
                state_key: original.id.clone(),
            }),
        )
        .unwrap();
        assert!(!state.contains_key(&original.id));
        assert!(current(&moved, &state).needs_backup);
        let result = perform_backup_single(&repo, dest_str, &[], None, &mut state);
        assert!(
            result.success && result.bundle_created,
            "{}",
            result.message
        );
        assert_eq!(fs::read(copy.join("book.txt")).unwrap(), b"two");
        git(&moved, &["bundle", "verify", bundle.to_str().unwrap()]);
        assert_eq!(fs::read_dir(dest.join("Repositories")).unwrap().count(), 1);
        assert_eq!(fs::read_dir(dest.join("GitMirror")).unwrap().count(), 1);
        let repo = current(&moved, &state);
        assert_eq!(repo.backup_folder.as_ref(), Some(&folder));
        assert!(!repo.needs_backup);
        assert!(perform_backup_single(&repo, dest_str, &[], None, &mut state).skipped);
    }

    #[test]
    fn mirrors_remote_refs_through_initial_clone_and_updates() {
        let temp = tempfile::tempdir().unwrap();
        let remote = temp.path().join("origin");
        let mirror = temp.path().join("mirror.git");
        fs::create_dir(&remote).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = create_silent_command("git")
                .current_dir(dir)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            out.stdout
        };
        git(&remote, &["init"]);
        git(&remote, &["commit", "--allow-empty", "-m", "first"]);
        git(&remote, &["branch", "old"]);
        let url = remote.to_str().unwrap();
        sync_remote_mirror(url, &mirror, None, true, None).unwrap();
        assert_eq!(git(&remote, &["show-ref"]), git(&mirror, &["show-ref"]));
        git(&remote, &["branch", "-D", "old"]);
        git(&remote, &["commit", "--allow-empty", "-m", "second"]);
        sync_remote_mirror(url, &mirror, None, false, None).unwrap();
        assert_ne!(git(&remote, &["show-ref"]), git(&mirror, &["show-ref"]));
        let preview = |preview: sync::SyncPreview| {
            assert_eq!(preview.items, ["refs/heads/old"]);
            Ok(())
        };
        let (_, retired) =
            sync_remote_mirror(url, &mirror, None, true, Some(("test", &preview))).unwrap();
        assert_eq!(retired, 1);
        assert_eq!(git(&remote, &["show-ref"]), git(&mirror, &["show-ref"]));
        let recovery = fs::read_dir(sync::retirement_parent(&mirror).unwrap())
            .unwrap()
            .find(|entry| entry.as_ref().unwrap().file_type().unwrap().is_dir())
            .unwrap()
            .unwrap()
            .path()
            .join("retired.bundle");
        assert!(String::from_utf8(git(
            &mirror,
            &["bundle", "list-heads", recovery.to_str().unwrap()]
        ))
        .unwrap()
        .contains("refs/heads/old"));
    }

    #[test]
    fn test_base64_encode() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(
            base64_encode(b"x-access-token:ghp_test123"),
            "eC1hY2Nlc3MtdG9rZW46Z2hwX3Rlc3QxMjM="
        );
    }
}
