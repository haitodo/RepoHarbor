#[cfg(test)]
use crate::copy_engine::copy_file_safely;
use crate::copy_engine::{copy_additive, timed, CopyJob, CopyMetrics};
use crate::managed::Payload;
use crate::matcher::{local_changed, output_paths, outputs_exist};
use crate::models::{
    BackupResult, BackupStateEntry, BackupStateMap, CustomBackupTarget, MatchedRepo,
};
use crate::repo_storage::{bind_backup, github_repo};
use crate::scanner::inspect_git_repository;
use crate::sync::{self, ConfirmSync, Entry, FolderSync, SyncOutcome, Tree};
use chrono::Local;
#[cfg(test)]
use filetime::set_file_mtime;
use filetime::FileTime;
use glob::Pattern;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};
use walkdir::WalkDir;

mod source_inventory;
pub(crate) use source_inventory::{custom_observation, repo_observation};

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

#[derive(Clone, Copy, Default)]
pub(crate) struct CopyStats {
    pub checked: usize,
    pub skipped: usize,
    pub copied: usize,
    pub bytes: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum ContentCheck<'a> {
    AmbiguousTimestamps,
    MatchingTimestamps,
    Managed {
        catalog: &'a crate::catalog::Catalog,
        matching_timestamps: bool,
        bypass_cache: bool,
    },
}

impl<'a> ContentCheck<'a> {
    pub(crate) fn managed(
        self,
        catalog: Option<&'a crate::catalog::Catalog>,
        bypass_cache: bool,
    ) -> Self {
        match (self, catalog) {
            (Self::AmbiguousTimestamps, Some(catalog)) => Self::Managed {
                catalog,
                matching_timestamps: false,
                bypass_cache,
            },
            (Self::MatchingTimestamps, Some(catalog)) => Self::Managed {
                catalog,
                matching_timestamps: true,
                bypass_cache,
            },
            _ => self,
        }
    }
}

pub(crate) type ValidateSync<'a> = dyn Fn(&Path, &Path, Option<&str>) -> Result<(), String> + 'a;

#[derive(Clone, Copy, Default)]
pub(crate) struct BackupOptions<'a> {
    pub catalog: Option<&'a crate::catalog::Catalog>,
    pub journal: Option<&'a crate::journal::Cache>,
    pub excludes: &'a [String],
    pub compare_contents: bool,
    pub validate_sync: Option<&'a ValidateSync<'a>>,
}

fn managed_catalog<'a>(
    options: BackupOptions<'a>,
    destination: &Path,
    explicit_files: bool,
) -> Option<(&'a crate::catalog::Catalog, &'a crate::ledger::Ledger)> {
    let catalog = options.catalog?;
    let ledger = catalog.ledger()?;
    catalog
        .manages_payload_root(destination, explicit_files)
        .then_some((catalog, ledger))
}

fn repo_payload<'a>(
    repo: &'a MatchedRepo,
    source: &'a Path,
    destination: &'a Path,
    previous_scope: Option<&'a str>,
    exclusions: &[String],
) -> Result<Payload<'a>, String> {
    let policy =
        serde_json::to_string(&(source, exclusions, repo.sync_deletions, &repo.sync_revision))
            .map_err(|e| e.to_string())?;
    Ok(Payload {
        id: format!("repo:{}", repo.id),
        policy,
        source,
        destination,
        explicit: None,
        mirror: repo.sync_deletions,
        previous_scope,
        revision: repo.sync_revision.as_deref(),
        name: &repo.name,
    })
}

fn custom_payload<'a>(
    target: &'a CustomBackupTarget,
    destination: &'a Path,
    exclusions: &[String],
) -> Result<Payload<'a>, String> {
    validate_target_settings(target)?;
    let source = if target.is_directory {
        Path::new(&target.path)
    } else {
        target
            .source_files()
            .next()
            .ok_or("コピー元がありません。")?
            .0
    };
    let explicit = (!target.is_directory).then(|| {
        target
            .source_files()
            .map(|(path, name)| (PathBuf::from(name), path.to_owned()))
            .collect()
    });
    let mirror = target.is_directory && target.sync_deletions;
    let policy = serde_json::to_string(&(
        source,
        target.is_directory,
        mirror,
        exclusions,
        &target.custom_excludes,
        &target.source_paths,
        &target.source_names,
    ))
    .map_err(|e| e.to_string())?;
    Ok(Payload {
        id: format!("custom:{}", target.id),
        policy,
        source,
        destination,
        explicit,
        mirror,
        previous_scope: target.sync_scope.as_deref(),
        revision: None,
        name: &target.name,
    })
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

pub(crate) fn remove_file_safely(path: &Path) -> io::Result<()> {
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
        BackupOptions {
            excludes: custom_excludes,
            ..Default::default()
        },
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
    options: BackupOptions<'_>,
    github_token: Option<&str>,
    state_map: &mut BackupStateMap,
    confirm: &ConfirmSync<'_>,
    on_step: F,
) -> BackupResult
where
    F: Fn(&str, usize, usize, usize, u64),
{
    let custom_excludes = options.excludes;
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
        if let Err(error) = sync::validate_destination(dest_path, &history_path) {
            return fail(error);
        }
        if let Some(validate) = options.validate_sync.filter(|_| repo.sync_deletions) {
            if let Err(error) = validate(dest_path, &history_path, None) {
                return fail(error);
            }
        }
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
    if local.is_none()
        && !repo.sync_deletions
        && unchanged
        && remote_scope.as_deref() == previous_scope
        && outputs_exist(repo, dest_path, previous)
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
    let mut copy_metrics = CopyMetrics::default();
    let mut sync_scope = None;
    let mut sync_changed = false;
    let mut mirror_current = false;

    if let Some(ref local_path_str) = repo.local_path {
        let local_path = Path::new(local_path_str);
        if local_path.exists() {
            // ローカルバックアップ用ディレクトリを作成
            let managed = managed_catalog(options, &repos_dir, false);
            let validate_write = || {
                options
                    .validate_sync
                    .filter(|_| repo.sync_deletions)
                    .map_or(Ok(()), |validate| validate(dest_path, &repos_dir, None))
            };
            if managed.is_none() {
                if let Err(error) = validate_write() {
                    return fail(error);
                }
                if let Some(ledger) = options.catalog.and_then(|c| c.ledger()) {
                    if let Err(error) = ledger.invalidate(&repos_dir) {
                        return fail(error);
                    }
                }
            }
            let new_folder = managed.is_none()
                && !repo.sync_deletions
                && options.catalog.is_some_and(|c| {
                    fs::symlink_metadata(&repos_dir)
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                        && c.manages_folder(&repos_dir)
                });
            if managed.is_none() && !repo.sync_deletions && !new_folder {
                if let Err(error) = fs::create_dir_all(&repos_dir) {
                    return fail(format!("保存先を作成できません: {error}"));
                }
            }

            // 1. ローカルソースコードの差分コピー
            let last_progress = std::cell::Cell::new(CopyStats::default());
            let report_source = |stats: &CopyStats| {
                last_progress.set(*stats);
                on_step(
                    "ソースファイルの差分確認・コピー中...",
                    stats.checked,
                    stats.skipped,
                    stats.copied,
                    stats.bytes,
                );
            };
            report_source(&CopyStats::default());
            // A commit, checkout or index update can change bytes while preserving
            // size and mtime. A repeated dirty snapshot can also hide another edit.
            let verify_existing = options.compare_contents || !unchanged;
            let dirty = local.as_ref().is_some_and(|l| l.is_dirty);
            let journal = options
                .journal
                .filter(|_| managed.is_none() && !verify_existing && !dirty)
                .and_then(|cache| {
                    git_journal(
                        cache,
                        local_path,
                        &repos_dir,
                        custom_excludes,
                        &compiled_patterns,
                        repo.sync_deletions,
                    )
                });
            let copy = if let Some((catalog, ledger)) = managed {
                repo_payload(
                    repo,
                    local_path,
                    &repos_dir,
                    previous_scope,
                    custom_excludes,
                )
                .and_then(|payload| {
                    payload.run(
                        ledger,
                        catalog,
                        options.compare_contents,
                        !unchanged,
                        || {
                            repo_observation(
                                local_path,
                                &repos_dir,
                                custom_excludes,
                                options.journal,
                                dirty,
                            )
                        },
                        confirm,
                        &mut copy_metrics,
                        validate_write,
                        |_, stats| report_source(stats),
                    )
                })
                .map(|outcome| {
                    sync_changed = outcome.changed;
                    if repo.sync_deletions || outcome.retired > 0 {
                        result.message = sync_message(&outcome);
                        result.retired_entries = outcome.retired;
                    }
                    if repo.sync_deletions {
                        sync_scope = Some(outcome.scope);
                    }
                    outcome.stats
                })
            } else if repo.sync_deletions || new_folder {
                let folder = FolderSync {
                    new_only: new_folder,
                    name: &repo.name,
                    source: local_path,
                    destination: &repos_dir,
                    managed_destination: new_folder
                        || options
                            .catalog
                            .is_some_and(|catalog| catalog.manages_folder(&repos_dir)),
                    previous_scope,
                    confirm,
                    revision: repo.sync_revision.as_deref(),
                    compare_contents: options.compare_contents,
                    verify_matching: verify_existing,
                    journal: journal.as_ref(),
                    catalog: options.catalog,
                };
                folder
                    .run(
                        || local_tree(local_path, &repos_dir, &compiled_patterns, dirty),
                        &mut copy_metrics,
                        |_, stats| report_source(stats),
                    )
                    .map(|outcome| {
                        if repo.sync_deletions {
                            sync_changed =
                                outcome.changed || previous_scope != Some(&outcome.scope);
                            result.message = sync_message(&outcome);
                            result.retired_entries = outcome.retired;
                            sync_scope = Some(outcome.scope);
                        } else {
                            sync_changed = outcome.changed;
                        }
                        outcome.stats
                    })
            } else if let Some(count) = journal.as_ref().and_then(|p| p.unchanged()) {
                let stats = CopyStats {
                    checked: count,
                    skipped: count,
                    ..Default::default()
                };
                report_source(&stats);
                Ok(stats)
            } else if let Some(inventories) =
                journal.as_ref().and_then(journal_trees).filter(|_| {
                    options
                        .catalog
                        .is_some_and(|c| c.manages_folder(&repos_dir))
                })
            {
                copy_journal_additions(
                    local_path,
                    &repos_dir,
                    inventories,
                    options.catalog,
                    &mut copy_metrics,
                    report_source,
                )
                .map(|(stats, _)| stats)
            } else {
                copy_local_source_files(
                    local_path,
                    &repos_dir,
                    &compiled_patterns,
                    (
                        options.compare_contents,
                        verify_existing,
                        dirty && !verify_existing,
                    ),
                    journal.as_ref(),
                    options.catalog,
                    &mut copy_metrics,
                    report_source,
                )
            };
            match copy {
                Ok(stats) => {
                    if (stats.copied > 0 || sync_changed)
                        && options
                            .catalog
                            .is_some_and(|c| c.manages_folder(&repos_dir))
                    {
                        if let Some((pair, cache)) = journal.as_ref().zip(options.journal) {
                            pair.confirm_publication(
                                cache,
                                &repos_dir,
                                repo.sync_deletions,
                                stats.checked,
                            );
                        }
                    } else if !repo.sync_deletions && stats.copied == 0 {
                        if let Some(pair) = &journal {
                            pair.confirm(stats.checked);
                        }
                    }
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
                    let stats = last_progress.get();
                    result.source_files_copied = stats.copied;
                    result.files_checked = stats.checked;
                    result.files_skipped = stats.skipped;
                    result.bytes_transferred = stats.bytes;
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
        // ローカル無し: git clone --mirror または Git 参照の更新
        on_step("リモートミラー同期中...", 0, 0, 0, 0);
        match sync_remote_mirror(
            remote_url,
            &history_path,
            github_token,
            repo.sync_deletions,
            (remote_scope.as_deref() != previous_scope).then_some((repo.name.as_str(), confirm)),
        ) {
            Ok(update) => {
                if let Some((message, retired)) = update {
                    result.message = message;
                    result.retired_entries = retired;
                    result.bundle_created = true;
                } else {
                    result.message = "リモートとミラーのGit参照がすべて一致しています。".into();
                    mirror_current = true;
                }
                sync_scope = remote_scope;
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
            && (history_current || mirror_current)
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
            last_backup: if local.is_some()
                && !sync_changed
                && result.source_files_copied == 0
                && !result.bundle_created
            {
                previous
                    .and_then(|entry| entry.last_backup.clone())
                    .or_else(|| Some(timestamp.clone()))
            } else {
                Some(timestamp.clone())
            },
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
        "[{}] Repo: {}, Status: {}, Checked: {}, Skipped: {}, Copied: {} files, Bytes: {}, Bundle: {}, Message: {}{copy_metrics}\n",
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
    (compare_contents, verify_existing, verify_dirty): (bool, bool, bool),
    journal: Option<&crate::journal::Pair>,
    catalog: Option<&crate::catalog::Catalog>,
    metrics: &mut CopyMetrics,
    report_progress: impl Fn(&CopyStats),
) -> Result<CopyStats, String> {
    let mut stats = CopyStats::default();
    let mut jobs = Vec::new();
    let start = Instant::now();
    let visit = visit_local_source_files(
        src_dir,
        dest_dir,
        exclude_patterns,
        verify_dirty,
        true,
        |src, meta, dest, dirty| {
            stats.checked += 1;
            let check = if verify_existing
                || dirty
                || journal
                    .is_some_and(|p| dest.strip_prefix(dest_dir).is_ok_and(|rel| p.verify(rel)))
            {
                ContentCheck::MatchingTimestamps
            } else {
                ContentCheck::AmbiguousTimestamps
            };
            if timed(&mut metrics.comparison, || {
                file_needs_copy(src, meta, dest, check.managed(catalog, compare_contents))
            }) {
                jobs.push(
                    CopyJob::from_metadata(src, dest, meta)
                        .map_err(|e| format!("{}: {e}", src.display()))?,
                );
            } else {
                stats.skipped += 1;
            }
            if stats.checked.is_multiple_of(50) {
                report_progress(&stats);
            }
            Ok(false)
        },
    );
    metrics.discovery = start.elapsed().saturating_sub(metrics.comparison);
    let outcome = visit.and_then(|_| {
        copy_additive(
            src_dir,
            dest_dir,
            jobs,
            catalog,
            &mut stats,
            metrics,
            &report_progress,
        )
    });
    report_progress(&stats);
    outcome?;
    Ok(stats)
}

fn git_journal(
    cache: &crate::journal::Cache,
    src: &Path,
    dest: &Path,
    excludes: &[String],
    patterns: &[Pattern],
    mirror: bool,
) -> Option<crate::journal::Pair> {
    use sha2::{Digest, Sha256};
    // Git's index, external excludes and worktree settings can change outside the watched root.
    let output = create_silent_command("git")
        .current_dir(src)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut files = HashSet::new();
    let mut dirs = HashSet::new();
    for raw in output.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let path = crate::scanner::git_path(raw)?;
        if patterns
            .iter()
            .any(|p| p.matches(&path.to_string_lossy().replace('\\', "/")))
        {
            continue;
        }
        files.insert(path);
        dirs.extend(path.ancestors().skip(1));
    }
    let policy =
        serde_json::to_string(&(format!("{:x}", Sha256::digest(&output.stdout)), excludes)).ok()?;
    cache.pair(src, dest, &policy, mirror, true, |p, dir| {
        if dir {
            dirs.contains(p)
        } else {
            files.contains(p)
        }
    })
}

fn local_tree(
    src: &Path,
    dest: &Path,
    patterns: &[Pattern],
    verify_dirty: bool,
) -> Result<Tree, String> {
    local_tree_from_selection(src, dest, &git_source_list(src, patterns, verify_dirty)?)
}

fn local_tree_from_selection(
    src: &Path,
    dest: &Path,
    files: &HashMap<PathBuf, bool>,
) -> Result<Tree, String> {
    let mut tree = Tree::new();
    visit_git_selection(src, dest, files, false, |_, meta, path, dirty| {
        let relative = path.strip_prefix(dest).map_err(|e| e.to_string())?;
        for parent in relative
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            if tree.contains_key(parent) {
                break;
            }
            tree.insert(parent.to_owned(), Entry::Directory);
        }
        tree.insert(
            relative.to_owned(),
            Entry::file(meta, dirty).map_err(|e| e.to_string())?,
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

pub(crate) fn repo_files_need_backup(
    repo: &MatchedRepo,
    destination: &Path,
    previous: Option<&BackupStateEntry>,
    inspect_files: bool,
    options: BackupOptions<'_>,
) -> bool {
    let exclusions = options.excludes;
    let catalog = options.catalog;
    if repo.local_git_status.as_deref() == Some("Offline") {
        return false;
    }
    if crate::catalog::check_status(catalog).is_err() {
        return true;
    }
    if !repo.sync_deletions && (!inspect_files || repo.local_path.is_none()) {
        return false;
    }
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
    if inspect_files {
        if let Some(catalog) = catalog.filter(|c| c.manages_folder(&worktree)) {
            if check_separate_directories(source, &worktree).is_err() {
                return true;
            }
            let dirty = repo.local_git_status.as_deref() != Some("Clean");
            return repo_payload(repo, source, &worktree, recorded_scope, exclusions).map_or(
                true,
                |payload| {
                    payload.needs_backup(
                        catalog,
                        options.compare_contents,
                        previous.is_none_or(|entry| entry.head != repo.head_sha),
                        || repo_observation(source, &worktree, exclusions, options.journal, dirty),
                    )
                },
            );
        }
    }
    if !repo.sync_deletions {
        return check_local_source_needs_backup(
            source,
            &worktree,
            exclusions,
            (repo.local_git_status.as_deref() == Some("Clean")).then_some(recorded_scope.is_some()),
            catalog,
            options.compare_contents,
        );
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
        if !options.compare_contents && repo.local_git_status.as_deref() == Some("Clean") {
            if let Some(needed) = git_journal_needs_backup(
                source, &worktree, exclusions, &patterns, true, true, catalog,
            ) {
                return needed;
            }
        }
        local_tree(
            source,
            &worktree,
            &patterns,
            repo.local_git_status.as_deref() != Some("Clean"),
        )
        .and_then(|tree| {
            sync::has_changes(&tree, source, &worktree, catalog, options.compare_contents)
        })
        .unwrap_or(true)
    })
}

pub(crate) fn check_local_source_needs_backup(
    src: &Path,
    dest: &Path,
    excludes: &[String],
    journal_mirror: Option<bool>,
    catalog: Option<&crate::catalog::Catalog>,
    strict: bool,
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
    if let Some(needed) = journal_mirror.filter(|_| !strict).and_then(|mirror| {
        git_journal_needs_backup(src, dest, excludes, &patterns, mirror, false, catalog)
    }) {
        return needed;
    }
    visit_local_source_files(
        src,
        dest,
        &patterns,
        journal_mirror.is_none(),
        true,
        |src, meta, dest, dirty| {
            if crate::catalog::check_status(catalog).is_err() {
                return Ok(true);
            }
            let check = if dirty || strict {
                ContentCheck::MatchingTimestamps
            } else {
                ContentCheck::AmbiguousTimestamps
            };
            Ok(file_needs_copy(
                src,
                meta,
                dest,
                check.managed(catalog, strict),
            ))
        },
    )
    .unwrap_or(true)
}

fn git_journal_needs_backup(
    src: &Path,
    dest: &Path,
    excludes: &[String],
    patterns: &[Pattern],
    mirror: bool,
    check_extras: bool,
    catalog: Option<&crate::catalog::Catalog>,
) -> Option<bool> {
    let pair = git_journal(
        crate::journal::active()?,
        src,
        dest,
        excludes,
        patterns,
        mirror,
    )?;
    pair.previously_verified().then(|| {
        journal_matching_files(src, dest, &pair, check_extras, catalog, || {
            local_tree(src, dest, patterns, false)
        })
        .is_none()
    })
}

fn visit_local_source_files(
    src_dir: &Path,
    dest_dir: &Path,
    exclude_patterns: &[Pattern],
    verify_dirty: bool,
    validate_destination: bool,
    visit: impl FnMut(&Path, &fs::Metadata, &Path, bool) -> Result<bool, String>,
) -> Result<bool, String> {
    let files = git_source_list(src_dir, exclude_patterns, verify_dirty)?;
    visit_git_selection(src_dir, dest_dir, &files, validate_destination, visit)
}

fn git_source_list(
    src_dir: &Path,
    exclude_patterns: &[Pattern],
    verify_dirty: bool,
) -> Result<HashMap<PathBuf, bool>, String> {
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
    // Git can list the same path as both cached and modified.
    let mut files = HashMap::new();
    for record in output.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let (tag, rest) = record.split_first().unwrap();
        let raw = rest
            .strip_prefix(b" ")
            .ok_or("git ls-files の出力形式が不正です。")?;
        let rel_path = crate::scanner::git_path(raw).ok_or("Git のファイル名を読み取れません。")?;
        if rel_path.as_os_str().is_empty()
            || !rel_path
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        {
            return Err(format!("invalid relative path: {}", rel_path.display()));
        }
        let rel_str = rel_path.to_string_lossy().replace('\\', "/");

        // カスタム除外パターンのチェック
        let is_excluded = exclude_patterns.iter().any(|p| p.matches(&rel_str));
        if is_excluded {
            continue;
        }
        *files.entry(rel_path.to_owned()).or_insert(false) |=
            verify_dirty && matches!(tag, b'C' | b'?');
    }
    if verify_dirty {
        // ls-files --modified covers unstaged edits. A staged-only file is
        // still dirty and needs a byte comparison even when its stamp matches.
        let staged = create_silent_command("git")
            .current_dir(src_dir)
            .args([
                "diff",
                "--cached",
                "--name-only",
                "--no-renames",
                "-z",
                "--",
            ])
            .output()
            .map_err(|e| format!("git diff --cached: {e}"))?;
        if !staged.status.success() {
            return Err(String::from_utf8_lossy(&staged.stderr).trim().to_owned());
        }
        for raw in staged.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
            let path = crate::scanner::git_path(raw).ok_or("Git のファイル名を読み取れません。")?;
            if let Some(dirty) = files.get_mut(path) {
                *dirty = true;
            }
        }
    }
    Ok(files)
}

fn visit_git_selection(
    src_dir: &Path,
    dest_dir: &Path,
    files: &HashMap<PathBuf, bool>,
    validate_destination: bool,
    mut visit: impl FnMut(&Path, &fs::Metadata, &Path, bool) -> Result<bool, String>,
) -> Result<bool, String> {
    let mut errors = Vec::new();
    let root = validate_destination
        .then(|| dest_dir.canonicalize().map_err(|e| e.to_string()))
        .transpose()?;
    let mut checked_dirs = HashSet::new();
    for (rel_path, &dirty) in files {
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

    // Tracked files can legitimately be deleted. A disconnected worktree can
    // make every metadata lookup fail with the same NotFound result.
    if !fs::metadata(src_dir)
        .map_err(|e| format!("{}: {e}", src_dir.display()))?
        .is_dir()
    {
        return Err(format!("フォルダを読み込めません: {}", src_dir.display()));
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

#[cfg(test)]
fn should_copy_file(src: &Path, dest: &Path) -> bool {
    src.metadata().map_or(true, |meta| {
        file_needs_copy(src, &meta, dest, ContentCheck::AmbiguousTimestamps)
    })
}

fn file_needs_copy(src: &Path, src_meta: &fs::Metadata, dest: &Path, check: ContentCheck) -> bool {
    fs::symlink_metadata(dest).map_or(true, |saved| {
        metadata_needs_copy(src, src_meta, dest, &saved, check)
    })
}

// Windows directory enumeration returns the children's metadata in a single listing.
// Load it only for directories with multiple requested files, and keep one directory in memory.
#[derive(Default)]
struct DestinationFiles {
    parent: PathBuf,
    entries: Option<HashMap<std::ffi::OsString, fs::Metadata>>,
}

impl DestinationFiles {
    fn needs_copy(
        &mut self,
        src: &Path,
        meta: &fs::Metadata,
        dest: &Path,
        check: ContentCheck,
        directory_target: bool,
    ) -> bool {
        if cfg!(windows) && directory_target {
            if let Some(saved) = self.listed_metadata(dest) {
                return metadata_needs_copy(src, meta, dest, saved, check);
            }
        }
        // Also handles distinct spelling of a name on case-insensitive volumes.
        file_needs_copy(src, meta, dest, check)
    }

    fn listed_metadata(&mut self, dest: &Path) -> Option<&fs::Metadata> {
        let parent = dest.parent()?;
        if self.parent != parent {
            self.parent = parent.to_owned();
            self.entries = None;
            return None;
        }
        let entries = self.entries.get_or_insert_with(|| {
            fs::read_dir(parent)
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let entry = item.ok()?;
                    Some((entry.file_name(), entry.metadata().ok()?))
                })
                .collect()
        });
        entries.get(dest.file_name()?)
    }
}

fn metadata_needs_copy(
    src: &Path,
    src_meta: &fs::Metadata,
    dest: &Path,
    dest_meta: &fs::Metadata,
    check: ContentCheck,
) -> bool {
    if !src_meta.is_file() || !dest_meta.is_file() || src_meta.len() != dest_meta.len() {
        return true;
    }
    let (Ok(s), Ok(d)) = (src_meta.modified(), dest_meta.modified()) else {
        return true;
    };
    timestamps_need_copy(src, s, dest, d, check)
}

pub(crate) fn timestamps_need_copy(
    src: &Path,
    s: SystemTime,
    dest: &Path,
    d: SystemTime,
    check: ContentCheck,
) -> bool {
    compare_timestamps(src, s, dest, d, check).unwrap_or(true)
}

pub(crate) fn compare_timestamps(
    src: &Path,
    s: SystemTime,
    dest: &Path,
    d: SystemTime,
    check: ContentCheck,
) -> io::Result<bool> {
    let dest_nanos = FileTime::from_system_time(d).nanoseconds();
    if s == d {
        // Git の変更情報、引き継ぎ、秒単位の時刻では、メタデータの一致だけに頼らない。
        return Ok((matches!(
            check,
            ContentCheck::MatchingTimestamps
                | ContentCheck::Managed {
                    matching_timestamps: true,
                    ..
                }
        ) || dest_nanos == 0)
            && !contents_match(src, dest, check)?);
    }
    let difference = s.duration_since(d).unwrap_or_else(|e| e.duration());
    if difference.as_secs() >= 2 {
        return Ok(true);
    }
    // Subsecond digits bound how much rounding the destination could have applied.
    // For example, a time ending in .123 can be rounded to milliseconds at most.
    if dest_nanos != 0 {
        let mut tick_ns = 1_000_000_000u32;
        while !dest_nanos.is_multiple_of(tick_ns) {
            tick_ns /= 10;
        }
        if difference >= std::time::Duration::from_nanos(u64::from(tick_ns)) {
            return Ok(true);
        }
    }
    Ok(!contents_match(src, dest, check)?)
}

fn contents_match(src: &Path, dest: &Path, check: ContentCheck) -> io::Result<bool> {
    let (catalog, matching_timestamps) = match check {
        ContentCheck::Managed {
            catalog,
            matching_timestamps,
            bypass_cache,
        } => {
            if let Some(equal) = catalog.equal(src, dest, bypass_cache)? {
                return Ok(equal);
            }
            (Some(catalog), matching_timestamps || bypass_cache)
        }
        ContentCheck::MatchingTimestamps => (None, true),
        ContentCheck::AmbiguousTimestamps => (None, false),
    };
    let source_file = fs::File::open(src)?;
    let saved_file = fs::File::open(dest)?;
    #[cfg(windows)]
    if !matching_timestamps {
        return crate::content_cache::equal(src, dest, &source_file, &saved_file, catalog);
    }
    #[cfg(not(windows))]
    let _ = matching_timestamps;
    compare_open_files(&source_file, &saved_file, catalog)
}

#[cfg(all(test, windows))]
thread_local! { static BODY_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

pub(crate) fn compare_open_files(
    source: &fs::File,
    saved: &fs::File,
    catalog: Option<&crate::catalog::Catalog>,
) -> io::Result<bool> {
    use std::io::{BufRead, BufReader};
    #[cfg(all(test, windows))]
    BODY_COMPARISONS.set(BODY_COMPARISONS.get() + 1);
    let mut a = BufReader::new(source);
    let mut b = BufReader::new(saved);
    loop {
        crate::catalog::check_status(catalog)?;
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

fn mirror_command(mirror: &Path) -> Command {
    let mut cmd = create_silent_command("git");
    // Select the backup explicitly so Git can open it on volumes without ownership metadata.
    cmd.arg("--git-dir").arg(mirror);
    cmd
}

fn remote_command(mut cmd: Command, remote_url: &str, token: Option<&str>) -> Command {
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

struct MirrorChanges {
    needs_fetch: bool,
    extras: Vec<(String, String)>,
    new_head: Option<String>,
}

fn mirror_changes(
    remote_url: &str,
    mirror: &Path,
    token: Option<&str>,
) -> Result<MirrorChanges, String> {
    let remote = git_output(
        remote_command(create_silent_command("git"), remote_url, token).args([
            "ls-remote",
            "--symref",
            "--",
            remote_url,
        ]),
    )?;
    let remote = std::str::from_utf8(&remote).map_err(|e| e.to_string())?;
    let mut remote_refs = HashMap::new();
    let mut head = None;
    for line in remote.lines() {
        let (value, name) = line
            .split_once('\t')
            .ok_or("リモートの Git 参照一覧を読み取れません。")?;
        if let Some(branch) = value
            .strip_prefix("ref: ")
            .filter(|s| s.starts_with("refs/") && name == "HEAD")
        {
            head = Some(branch);
            continue;
        }
        if !matches!(value.len(), 40 | 64)
            || !value.bytes().all(|b| b.is_ascii_hexdigit())
            || (name != "HEAD" && !name.starts_with("refs/"))
        {
            return Err("リモートの Git 参照一覧を読み取れません。".into());
        }
        if name != "HEAD" && !name.ends_with("^{}") {
            remote_refs.insert(name, value);
        }
    }
    let mut new_head = None;
    if let Some(branch) = head.filter(|name| remote_refs.contains_key(name)) {
        let local_head = mirror_command(mirror)
            .args(["symbolic-ref", "--quiet", "HEAD"])
            .output()
            .map_err(|e| e.to_string())?;
        if !local_head.status.success() && local_head.status.code() != Some(1) {
            return Err(String::from_utf8_lossy(&local_head.stderr).into_owned());
        }
        if String::from_utf8_lossy(&local_head.stdout).trim_end() != branch {
            new_head = Some(branch.to_owned());
        }
    }
    let local = git_output(
        mirror_command(mirror).args(["for-each-ref", "--format=%(objectname)%09%(refname)"]),
    )?;
    let local = std::str::from_utf8(&local).map_err(|e| e.to_string())?;
    let mut needs_fetch = false;
    let mut extras = Vec::new();
    for line in local.lines() {
        let (oid, name) = line
            .split_once('\t')
            .ok_or("Git の参照一覧を読み取れません。")?;
        match remote_refs.remove(name) {
            Some(remote_oid) => needs_fetch |= oid != remote_oid,
            None => extras.push((oid.to_owned(), name.to_owned())),
        }
    }
    Ok(MirrorChanges {
        needs_fetch: needs_fetch || !remote_refs.is_empty(),
        extras,
        new_head,
    })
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
) -> Result<Option<(String, usize)>, String> {
    let existing = mirror_dir.is_dir();
    if existing && sync::is_link(&fs::symlink_metadata(mirror_dir).map_err(|e| e.to_string())?) {
        return Err("Gitミラーの保存先がリンクです。".into());
    }
    let mut changes = existing
        .then(|| mirror_changes(remote_url, mirror_dir, token))
        .transpose()?;
    if let Some((name, confirm)) = approval.filter(|_| sync_deletions) {
        confirm(sync::SyncPreview {
            name: name.to_owned(),
            destination: mirror_dir.display().to_string(),
            items: changes
                .iter()
                .flat_map(|c| &c.extras)
                .map(|(_, name)| name.clone())
                .collect(),
        })?;
        if let Some(before) = &changes {
            let current = mirror_changes(remote_url, mirror_dir, token)?;
            if current.extras != before.extras {
                return Err(
                    "確認中に退避対象の Git 参照が変わりました。再実行してください。".into(),
                );
            }
            changes = Some(current);
        }
    }
    if let Some(changes) = changes {
        let extras = if sync_deletions {
            changes.extras
        } else {
            Vec::new()
        };
        if !changes.needs_fetch && changes.new_head.is_none() && extras.is_empty() {
            return Ok(None);
        }
        if changes.needs_fetch {
            git_output(
                remote_command(mirror_command(mirror_dir), remote_url, token).args([
                    "fetch",
                    "--atomic",
                    "--no-prune",
                    "--no-prune-tags",
                    "--no-tags",
                    "--",
                    remote_url,
                    "+refs/*:refs/*",
                ]),
            )?;
        }
        if let Some(head) = &changes.new_head {
            git_output(mirror_command(mirror_dir).args(["symbolic-ref", "HEAD", head]))?;
        }
        if !extras.is_empty() {
            if mirror_changes(remote_url, mirror_dir, token)?.extras != extras {
                return Err(
                    "Git参照が変わったため、退避を中止しました。再実行してください。".into(),
                );
            }
            let retired = sync::retirement_folder(mirror_dir)?;
            let refs: String = extras.iter().map(|(_, name)| format!("{name}\n")).collect();
            git_with_input(
                mirror_command(mirror_dir)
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
                mirror_command(mirror_dir).args(["update-ref", "--no-deref", "--stdin"]),
                &deletes,
            )
            .map_err(|e| format!("{e} 退避先: {}", retired.display()))?;
            return Ok(Some((
                format!(
                    "Git参照 {}件を退避しました。 退避先: {}",
                    extras.len(),
                    retired.display()
                ),
                extras.len(),
            )));
        }
    } else {
        let parent = mirror_dir.parent().ok_or("ミラーの保存先が無効です。")?;
        let partial_dir = tempfile::Builder::new()
            .prefix(".mirror-")
            .tempdir_in(parent)
            .map_err(|e| e.to_string())?;
        let output = remote_command(create_silent_command("git"), remote_url, token)
            .args(["clone", "--mirror", "--", remote_url])
            .arg(partial_dir.path())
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
    Ok(Some((String::new(), 0)))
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
    if !valid_target_folder_names(target) {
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

fn valid_target_folder_names(target: &CustomBackupTarget) -> bool {
    valid_file_name(&target.name)
        && valid_file_name(&target.category)
        && target
            .destination_folder
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .is_none_or(valid_file_name)
}

fn check_output_name(name: &str, names: &mut HashSet<PathBuf>) -> Result<(), String> {
    if !valid_file_name(name) || !names.insert(crate::copy_engine::destination_key(Path::new(name)))
    {
        return Err(format!("無効または重複している保存ファイル名: {name}"));
    }
    Ok(())
}

pub(crate) fn validate_target_settings(target: &CustomBackupTarget) -> Result<(), String> {
    if !valid_target_folder_names(target) {
        return Err(
            "バックアップ名、カテゴリ、保存フォルダ名には有効なファイル名を指定してください。"
                .into(),
        );
    }
    if target.is_directory {
        for pattern in &target.custom_excludes {
            Pattern::new(pattern).map_err(|e| format!("無効な除外パターン {pattern}: {e}"))?;
        }
    } else {
        let mut names = HashSet::new();
        for (_, name) in target.source_files() {
            check_output_name(name, &mut names)?;
        }
    }
    Ok(())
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

fn custom_excluded(rel: &Path, dir: bool, patterns: &[Pattern]) -> bool {
    if dir {
        let name = rel.file_name().unwrap_or_default().to_string_lossy();
        if [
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
        .any(|v| name.eq_ignore_ascii_case(v))
        {
            return true;
        }
    }
    if patterns.is_empty() {
        return false;
    }
    let rel_name = rel.to_string_lossy().replace('\\', "/");
    let dir_name = dir.then(|| format!("{rel_name}/"));
    patterns
        .iter()
        .any(|p| p.matches(&rel_name) || dir_name.as_ref().is_some_and(|name| p.matches(name)))
}

fn custom_journal(
    target: &CustomBackupTarget,
    dest: &Path,
    options: BackupOptions<'_>,
) -> Option<crate::journal::Pair> {
    let cache = options
        .journal
        .filter(|_| target.is_directory && !options.compare_contents)?;
    if !dest.is_dir() && !options.catalog.is_some_and(|c| c.manages_folder(dest)) {
        return None;
    }
    let rules: Vec<_> = options
        .excludes
        .iter()
        .chain(&target.custom_excludes)
        .collect();
    let patterns = rules
        .iter()
        .map(|p| Pattern::new(p))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    cache.pair(
        Path::new(&target.path),
        dest,
        &serde_json::to_string(&rules).ok()?,
        target.sync_deletions,
        false,
        |rel, dir| !custom_excluded(rel, dir, &patterns),
    )
}

// Returns early when the visitor finds a difference during a status check.
fn visit_custom_files(
    target: &CustomBackupTarget,
    dest_root: &Path,
    global_excludes: &[String],
    visit: impl FnMut(&Path, &Path, &fs::Metadata) -> Result<bool, String>,
) -> Result<bool, String> {
    visit_custom_sources(target, dest_root, global_excludes, true, visit)
}

fn visit_custom_sources(
    target: &CustomBackupTarget,
    dest_root: &Path,
    global_excludes: &[String],
    validate_destination: bool,
    mut visit: impl FnMut(&Path, &Path, &fs::Metadata) -> Result<bool, String>,
) -> Result<bool, String> {
    let src = Path::new(&target.path);
    if !target.is_directory {
        let mut pairs = Vec::with_capacity(target.source_paths.len().max(1));
        let mut names = HashSet::new();
        let mut inputs = HashSet::new();
        for (source, name) in target.source_files() {
            let meta = fs::metadata(source).map_err(|e| format!("{}: {e}", source.display()))?;
            if !meta.is_file() {
                return Err(format!("ファイルを読み込めません: {}", source.display()));
            }
            check_output_name(name, &mut names)?;
            if validate_destination {
                inputs.insert(source.canonicalize().map_err(|e| e.to_string())?);
            }
            pairs.push((source, dest_root.join(name), meta));
        }
        if validate_destination {
            for (_, dest, _) in &pairs {
                if inputs.contains(&resolved_path(dest).map_err(|e| e.to_string())?) {
                    return Err(format!(
                        "コピー元と保存先が重なっています: {}",
                        dest.display()
                    ));
                }
            }
        }
        for (src, dest, meta) in pairs {
            if visit(src, &dest, &meta)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }

    if !src.is_dir() {
        return Err(format!("フォルダを読み込めません: {}", src.display()));
    }
    if validate_destination {
        check_separate_directories(src, dest_root).map_err(|e| e.to_string())?;
    }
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
        if entry.depth() > 0 && custom_excluded(rel, dir, &patterns) {
            if dir {
                walker.skip_current_dir();
            }
            continue;
        }
        // Preserve the existing behavior for file symlinks. Never descend into directory links.
        let metadata = if dir || entry.file_type().is_file() {
            entry.metadata().map_err(|e| e.to_string())?
        } else {
            match fs::metadata(path) {
                Ok(meta) if meta.is_file() => meta,
                Ok(_) => continue,
                Err(_) if validate_destination => continue,
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        };
        let dest = dest_root.join(rel);
        // FolderSync validates the entire destination separately from its source inventory.
        if validate_destination
            && dir
            && !target.sync_deletions
            && fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(format!("保存先がリンクです: {}", dest.display()));
        }
        if visit(path, &dest, &metadata)? {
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
    backup_custom_target(
        target,
        backup_dest,
        BackupOptions {
            excludes: global_excludes,
            ..Default::default()
        },
        &|_| Ok(()),
        on_step,
    )
}

fn custom_tree(
    target: &CustomBackupTarget,
    dest: &Path,
    excludes: &[String],
) -> Result<Tree, String> {
    custom_source_tree(target, dest, excludes, true)
}

fn custom_source_tree(
    target: &CustomBackupTarget,
    dest: &Path,
    excludes: &[String],
    validate_destination: bool,
) -> Result<Tree, String> {
    let mut tree = Tree::new();
    visit_custom_sources(
        target,
        dest,
        excludes,
        validate_destination,
        |source, path, meta| {
            let relative = path.strip_prefix(dest).map_err(|e| e.to_string())?;
            if !relative.as_os_str().is_empty() {
                let entry = if meta.is_dir() {
                    if sync::is_link(meta) {
                        return Err(format!(
                            "コピー元のフォルダがリンクです: {}",
                            source.display()
                        ));
                    }
                    Entry::Directory
                } else {
                    Entry::file(meta, false).map_err(|e| e.to_string())?
                };
                tree.insert(relative.to_owned(), entry);
            }
            Ok(false)
        },
    )?;
    Ok(tree)
}

fn journal_matching_files(
    src: &Path,
    dest: &Path,
    pair: &crate::journal::Pair,
    mirror: bool,
    catalog: Option<&crate::catalog::Catalog>,
    read_source: impl FnOnce() -> Result<Tree, String>,
) -> Option<usize> {
    if !dest.is_dir() {
        return None;
    }
    if let Some(count) = pair.unchanged() {
        return Some(count);
    }
    let source = match &pair.source {
        Some(v) => v.tree.clone(),
        None => std::sync::Arc::new(read_source().ok()?),
    };
    let disk = match &pair.destination {
        Some(v) => v.tree.clone(),
        None => std::sync::Arc::new(sync::destination_tree_for_status(dest, catalog).ok()?),
    };
    if mirror && source.len() != disk.len() {
        return None;
    }
    let mut count = 0;
    for (path, entry) in source.iter() {
        crate::catalog::check_status(catalog).ok()?;
        let saved = disk.get(path);
        if !(saved == Some(entry) && pair.verified_entry(path))
            && entry
                .needs_copy(
                    saved,
                    &src.join(path),
                    &dest.join(path),
                    pair.verify(path),
                    false,
                    catalog,
                )
                .ok()?
        {
            return None;
        }
        count += usize::from(matches!(entry, Entry::File { .. }));
    }
    Some(count)
}

fn journal_trees(pair: &crate::journal::Pair) -> Option<(&crate::journal::Pair, &Tree, &Tree)> {
    Some((
        pair,
        &pair.source.as_ref()?.tree,
        &pair.destination.as_ref()?.tree,
    ))
}

// Both inventories were checked for links, unstable writers, policy and journal
// continuity. The common-root lock keeps the destination stable through publication.
fn copy_journal_additions(
    source: &Path,
    destination: &Path,
    (pair, original, disk): (&crate::journal::Pair, &Tree, &Tree),
    catalog: Option<&crate::catalog::Catalog>,
    metrics: &mut CopyMetrics,
    mut report: impl FnMut(&CopyStats),
) -> Result<(CopyStats, bool), String> {
    let mut stats = CopyStats::default();
    let mut jobs = Vec::new();
    let mut created = false;
    let planned = timed(&mut metrics.comparison, || -> Result<(), String> {
        for (path, entry) in original {
            let Entry::File { size, modified, .. } = entry else {
                if disk.get(path) != Some(&Entry::Directory) {
                    let dir = destination.join(path);
                    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                    created = true;
                }
                continue;
            };
            stats.checked += 1;
            let saved = disk.get(path);
            if saved == Some(entry) && !pair.verify(path) {
                stats.skipped += 1;
            } else {
                let src = source.join(path);
                let dest = destination.join(path);
                if entry
                    .needs_copy(saved, &src, &dest, true, false, catalog)
                    .map_err(|e| format!("{}: {e}", dest.display()))?
                {
                    jobs.push(CopyJob::new(src, dest, *size, *modified));
                } else {
                    stats.skipped += 1;
                }
            }
            if stats.checked.is_multiple_of(50) {
                report(&stats);
            }
        }
        Ok(())
    });
    let outcome = planned.and_then(|_| {
        copy_additive(
            source,
            destination,
            jobs,
            catalog,
            &mut stats,
            metrics,
            &mut report,
        )
    });
    report(&stats);
    outcome?;
    Ok((stats, created))
}

pub(crate) fn backup_custom_target<F>(
    target: &mut CustomBackupTarget,
    backup_dest: &str,
    options: BackupOptions<'_>,
    confirm: &ConfirmSync<'_>,
    mut on_step: F,
) -> BackupResult
where
    F: FnMut(&str, usize, usize, usize, u64),
{
    on_step("バックアップ初期化中...", 0, 0, 0, 0);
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
    let source = Path::new(&target.path);
    if target.is_directory {
        if let Err(e) = check_separate_directories(source, &dest_root) {
            result.message = e.to_string();
            return result;
        }
    }
    let managed = managed_catalog(options, &dest_root, !target.is_directory);
    if let Some(catalog) = options.catalog.filter(|_| managed.is_none()) {
        let check = catalog
            .check_output(&dest_root, target.is_directory)
            .and_then(|()| {
                if target.is_directory {
                    return Ok(());
                }
                target
                    .source_files()
                    .try_for_each(|(_, name)| catalog.check_output(&dest_root.join(name), false))
            });
        if let Err(error) = check {
            result.message = error.to_string();
            return result;
        }
    }
    let validate_write = || {
        options
            .validate_sync
            .filter(|_| target.is_directory && target.sync_deletions)
            .map_or(Ok(()), |validate| {
                validate(Path::new(base), &dest_root, Some(&target.id))
            })
    };
    if managed.is_none() {
        if let Err(error) = validate_write() {
            result.message = error;
            return result;
        }
        if let Some(ledger) = options.catalog.and_then(|c| c.ledger()) {
            let invalidated = if target.is_directory {
                ledger.invalidate(&dest_root)
            } else {
                validate_target_settings(target).and_then(|_| {
                    target
                        .source_files()
                        .try_for_each(|(_, name)| ledger.invalidate(&dest_root.join(name)))
                })
            };
            if let Err(error) = invalidated {
                result.message = error;
                return result;
            }
        }
    }
    if managed.is_none()
        && target.is_directory
        && options.journal.is_some()
        && !options.compare_contents
    {
        on_step("NTFS変更ジャーナルを確認中...", 0, 0, 0, 0);
    }
    let journal = managed
        .is_none()
        .then(|| custom_journal(target, &dest_root, options))
        .flatten();
    let journal_unchanged = journal.as_ref().and_then(|p| p.unchanged()).is_some();
    let mut created_directory = false;
    let mut copy_metrics = CopyMetrics::default();
    let folder_with_catalog = managed.is_none() && target.is_directory && options.catalog.is_some();
    let missing = folder_with_catalog
        && !journal_unchanged
        && !target.sync_deletions
        && fs::symlink_metadata(&dest_root).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    let inventories = journal.as_ref().and_then(journal_trees);
    let common_folder = folder_with_catalog
        && !journal_unchanged
        && (target.sync_deletions || missing || inventories.is_some())
        && options
            .catalog
            .is_some_and(|c| c.manages_folder(&dest_root));
    let new_folder = common_folder && missing;
    let outcome = if let Some((catalog, ledger)) = managed {
        custom_payload(target, &dest_root, options.excludes)
            .and_then(|payload| {
                payload.run(
                    ledger,
                    catalog,
                    options.compare_contents,
                    false,
                    || custom_observation(target, &dest_root, options.excludes, options.journal),
                    confirm,
                    &mut copy_metrics,
                    validate_write,
                    |step, stats| {
                        on_step(
                            step,
                            stats.checked,
                            stats.skipped,
                            stats.copied,
                            stats.bytes,
                        );
                        result.files_checked = stats.checked;
                        result.files_skipped = stats.skipped;
                        result.source_files_copied = stats.copied;
                        result.bytes_transferred = stats.bytes;
                    },
                )
            })
            .map(|outcome| {
                result.files_checked = outcome.stats.checked;
                result.files_skipped = outcome.stats.skipped;
                result.source_files_copied = outcome.stats.copied;
                result.bytes_transferred = outcome.stats.bytes;
                created_directory = outcome.changed;
                if (target.is_directory && target.sync_deletions) || outcome.retired > 0 {
                    result.message = sync_message(&outcome);
                    result.retired_entries = outcome.retired;
                }
                if target.is_directory && target.sync_deletions {
                    target.sync_scope = Some(outcome.scope);
                } else {
                    target.sync_scope = None;
                }
            })
    } else if target.is_directory && (target.sync_deletions || new_folder) {
        if !journal_unchanged {
            on_step("ファイル一覧を取得中...", 0, 0, 0, 0);
        }
        let folder = FolderSync {
            new_only: new_folder,
            name: &target.name,
            source: Path::new(&target.path),
            destination: &dest_root,
            managed_destination: common_folder,
            previous_scope: target.sync_scope.as_deref(),
            confirm,
            revision: None,
            compare_contents: options.compare_contents,
            verify_matching: options.compare_contents,
            journal: journal.as_ref(),
            catalog: options.catalog,
        };
        folder
            .run(
                || custom_tree(target, &dest_root, options.excludes),
                &mut copy_metrics,
                |step, stats| {
                    result.files_checked = stats.checked;
                    result.files_skipped = stats.skipped;
                    result.source_files_copied = stats.copied;
                    result.bytes_transferred = stats.bytes;
                    on_step(
                        if journal_unchanged {
                            "変更ジャーナル確認済み"
                        } else {
                            step
                        },
                        stats.checked,
                        stats.skipped,
                        stats.copied,
                        stats.bytes,
                    )
                },
            )
            .map(|sync| {
                if new_folder {
                    created_directory = true;
                    target.sync_scope = None;
                    return;
                }
                created_directory =
                    sync.changed || target.sync_scope.as_deref() != Some(&sync.scope);
                result.message = sync_message(&sync);
                if !created_directory && journal_unchanged {
                    result.message = format!(
                        "NTFS変更ジャーナル確認済み（{}件変更なし）",
                        sync.stats.skipped
                    );
                }
                result.retired_entries = sync.retired;
                target.sync_scope = Some(sync.scope);
            })
    } else if let Some(inventories) = inventories.filter(|_| common_folder) {
        target.sync_scope = None;
        copy_journal_additions(
            source,
            &dest_root,
            inventories,
            options.catalog,
            &mut copy_metrics,
            |stats| {
                result.files_checked = stats.checked;
                result.files_skipped = stats.skipped;
                result.source_files_copied = stats.copied;
                result.bytes_transferred = stats.bytes;
                on_step(
                    "差分検査・保存中...",
                    stats.checked,
                    stats.skipped,
                    stats.copied,
                    stats.bytes,
                );
            },
        )
        .map(|(stats, created)| {
            created_directory = created;
            if !created && stats.copied == 0 {
                inventories.0.confirm(stats.checked);
            }
        })
    } else if let Some(count) = journal.as_ref().and_then(|p| {
        let count = journal_matching_files(source, &dest_root, p, false, options.catalog, || {
            custom_tree(target, &dest_root, options.excludes)
        })?;
        p.confirm(count);
        Some(count)
    }) {
        target.sync_scope = None;
        result.files_checked = count;
        result.files_skipped = count;
        let step = if journal_unchanged {
            "NTFS変更ジャーナル確認済み"
        } else {
            "差分検査完了"
        };
        result.message = format!("{step}（{count}件変更なし）");
        on_step(step, count, count, 0, 0);
        Ok(())
    } else {
        on_step("差分検査中...", 0, 0, 0, 0);
        target.sync_scope = None;
        let check = if options.compare_contents {
            ContentCheck::MatchingTimestamps
        } else {
            ContentCheck::AmbiguousTimestamps
        };
        let mut stats = CopyStats::default();
        let mut jobs = Vec::new();
        let mut listing = DestinationFiles::default();
        let start = Instant::now();
        let visit = visit_custom_files(target, &dest_root, options.excludes, |src, dest, meta| {
            if meta.is_dir() {
                if !dest.is_dir() {
                    fs::create_dir_all(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
                    created_directory = true;
                }
            } else {
                stats.checked += 1;
                let check = if journal
                    .as_ref()
                    .is_some_and(|p| dest.strip_prefix(&dest_root).is_ok_and(|r| p.verify(r)))
                {
                    ContentCheck::MatchingTimestamps
                } else {
                    check
                };
                if timed(&mut copy_metrics.comparison, || {
                    listing.needs_copy(
                        src,
                        meta,
                        dest,
                        check.managed(options.catalog, options.compare_contents),
                        target.is_directory,
                    )
                }) {
                    jobs.push(
                        CopyJob::from_metadata(src, dest, meta)
                            .map_err(|e| format!("{}: {e}", src.display()))?,
                    );
                } else {
                    stats.skipped += 1;
                }
                if stats.checked.is_multiple_of(50) {
                    on_step(
                        "差分検査中...",
                        stats.checked,
                        stats.skipped,
                        stats.copied,
                        stats.bytes,
                    );
                }
            }
            Ok(false)
        });
        copy_metrics.discovery = start.elapsed().saturating_sub(copy_metrics.comparison);
        let outcome = visit.and_then(|_| {
            copy_additive(
                source,
                &dest_root,
                jobs,
                options.catalog,
                &mut stats,
                &mut copy_metrics,
                |stats| {
                    on_step(
                        "差分ファイルを保存中...",
                        stats.checked,
                        stats.skipped,
                        stats.copied,
                        stats.bytes,
                    );
                },
            )
        });
        result.files_checked = stats.checked;
        result.files_skipped = stats.skipped;
        result.source_files_copied = stats.copied;
        result.bytes_transferred = stats.bytes;
        outcome
    };

    match outcome {
        Ok(_) => {
            if common_folder && (created_directory || result.source_files_copied > 0) {
                if let Some((pair, cache)) = journal.as_ref().zip(options.journal) {
                    pair.confirm_publication(
                        cache,
                        &dest_root,
                        target.sync_deletions,
                        result.files_checked,
                    );
                }
            }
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
            let path = target.backup_item_path(dest_root);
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
        "[{}] Target: {}, Type: CustomTarget, Category: {}, Status: {}, Checked: {}, Skipped: {}, Copied: {}, Bytes: {}, Message: {}{copy_metrics}\n",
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
    let Ok(catalog) = crate::catalog::Catalog::status(Path::new(backup_dest.trim())) else {
        return true;
    };
    custom_target_needs_backup(
        target,
        backup_dest,
        BackupOptions {
            excludes: global_excludes,
            journal: crate::journal::active(),
            catalog: catalog.as_ref(),
            compare_contents: false,
            validate_sync: None,
        },
    )
}

pub(crate) fn custom_target_needs_backup(
    target: &CustomBackupTarget,
    backup_dest: &str,
    options: BackupOptions<'_>,
) -> bool {
    let global_excludes = options.excludes;
    let catalog = options.catalog;
    if crate::catalog::check_status(catalog).is_err() {
        return true;
    }
    let Some(dest) = resolve_custom_target_dest_root(target, backup_dest) else {
        return true;
    };
    if target.is_directory && check_separate_directories(Path::new(&target.path), &dest).is_err() {
        return true;
    }
    if let Some(catalog) = catalog.filter(|c| c.manages_payload_root(&dest, !target.is_directory)) {
        return custom_payload(target, &dest, global_excludes).map_or(true, |payload| {
            payload.needs_backup(catalog, options.compare_contents, false, || {
                custom_observation(target, &dest, global_excludes, options.journal)
            })
        });
    }
    if let Some(pair) = custom_journal(target, &dest, options) {
        if pair.previously_verified() {
            let source = Path::new(&target.path);
            if target.sync_deletions
                && !sync::folder_scope(source, &dest, None)
                    .is_ok_and(|s| target.sync_scope.as_deref() == Some(s.as_str()))
            {
                return true;
            }
            return journal_matching_files(
                source,
                &dest,
                &pair,
                target.sync_deletions,
                catalog,
                || custom_tree(target, &dest, global_excludes),
            )
            .is_none();
        }
    }
    if crate::catalog::check_status(catalog).is_err() {
        return true;
    }
    if target.is_directory && target.sync_deletions {
        let source = Path::new(&target.path);
        return sync::folder_scope(source, &dest, None).map_or(true, |scope| {
            target.sync_scope.as_deref() != Some(scope.as_str())
                || custom_tree(target, &dest, global_excludes)
                    .and_then(|tree| {
                        sync::has_changes(&tree, source, &dest, catalog, options.compare_contents)
                    })
                    .unwrap_or(true)
        });
    }
    let mut listing = DestinationFiles::default();
    let check = if options.compare_contents {
        ContentCheck::MatchingTimestamps
    } else {
        ContentCheck::AmbiguousTimestamps
    };
    visit_custom_files(target, &dest, global_excludes, |src, dest, meta| {
        crate::catalog::check_status(catalog).map_err(|e| e.to_string())?;
        Ok(if meta.is_dir() {
            !dest.is_dir()
        } else {
            listing.needs_copy(
                src,
                meta,
                dest,
                check.managed(catalog, options.compare_contents),
                target.is_directory,
            )
        })
    })
    .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    #[cfg(windows)]
    mod content_cache;
    mod ledger;
    mod managed;
    #[cfg(windows)]
    mod ntfs;
    mod source_inventory;
    mod timing;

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
    #[ignore = "local unchanged-folder timing"]
    fn time_unchanged_custom_folder() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir(&base).unwrap();
        let data = vec![0x5a; 64 * 1024];
        let mtime = FileTime::from_unix_time(1_700_000_000, 123_456_700);
        for group in 0..32 {
            let dir = source.join(group.to_string());
            fs::create_dir_all(&dir).unwrap();
            for index in 0..32 {
                let file = dir.join(format!("{index}.bin"));
                fs::write(&file, &data).unwrap();
                set_file_mtime(&file, mtime).unwrap();
            }
        }
        let mut target = custom_folder(&source);
        let base = base.to_str().unwrap();
        for sync in [false, true] {
            target.sync_deletions = sync;
            let run = |t: &mut CustomBackupTarget| {
                perform_backup_custom_target_with_progress(t, base, &[], |_, _, _, _, _| {})
            };
            assert!(run(&mut target).success);
            for _ in 0..3 {
                let started = std::time::Instant::now();
                let result = run(&mut target);
                assert!(result.success && result.skipped, "{}", result.message);
                assert_eq!(result.files_skipped, 1024);
                eprintln!("sync_deletions={sync}: {:?}", started.elapsed());
            }
        }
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
    fn custom_backup_compares_ambiguous_times_and_respects_content_check_setting() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&base).unwrap();
        let src = source.join("file");
        fs::write(&src, b"new").unwrap();
        let precise = FileTime::from_unix_time(30, 123_456_700);
        let coarse = FileTime::from_unix_time(30, 0);
        let mut target = custom_folder(&source);
        let base = base.to_str().unwrap();
        let dest_root = resolve_custom_target_dest_root(&target, base).unwrap();
        fs::create_dir_all(&dest_root).unwrap();
        let dest = dest_root.join("file");
        let run = |target: &mut CustomBackupTarget, compare_contents| {
            let mut checked = 0;
            let result = backup_custom_target(
                target,
                base,
                BackupOptions {
                    excludes: &[],
                    compare_contents,
                    journal: None,
                    catalog: None,
                    validate_sync: None,
                },
                &|_| Ok(()),
                |_, n, _, _, _| checked = n,
            );
            assert!(result.success, "{}", result.message);
            if target.sync_deletions {
                assert_eq!(checked, 1);
            }
            result
        };
        for sync in [true, false] {
            target.sync_deletions = sync;
            fs::write(&dest, b"old").unwrap();
            set_file_mtime(&src, precise).unwrap();
            set_file_mtime(&dest, precise).unwrap();
            if sync {
                // Existing destination on the first confirmed sync gets a full comparison.
                assert_eq!(run(&mut target, false).source_files_copied, 1);
                fs::write(&dest, b"old").unwrap();
                set_file_mtime(&dest, precise).unwrap();
            }
            assert!(run(&mut target, false).skipped);
            assert_eq!(fs::read(&dest).unwrap(), b"old");
            assert_eq!(run(&mut target, true).source_files_copied, 1);
            assert_eq!(fs::read(&dest).unwrap(), b"new");
            fs::write(&dest, b"old").unwrap();
            set_file_mtime(&src, coarse).unwrap();
            set_file_mtime(&dest, coarse).unwrap();
            assert_eq!(run(&mut target, false).source_files_copied, 1);
            assert_eq!(fs::read(&dest).unwrap(), b"new");
        }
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
    fn status_detects_content_changes_at_whole_second_timestamps() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&base).unwrap();
        let base = base.to_str().unwrap();
        let path = src.join("data");
        let stamp = FileTime::from_unix_time(1_700_000_000, 0);
        for mirror in [false, true] {
            let mut target = custom_folder(&src);
            target.sync_deletions = mirror;
            fs::write(&path, b"old").unwrap();
            set_file_mtime(&path, stamp).unwrap();
            let run = |t: &mut CustomBackupTarget| {
                perform_backup_custom_target_with_progress(t, base, &[], |_, _, _, _, _| {})
            };
            assert!(run(&mut target).success);
            assert!(!check_custom_target_needs_backup(&target, base, &[]));
            fs::write(&path, b"new").unwrap();
            set_file_mtime(&path, stamp).unwrap();
            assert!(check_custom_target_needs_backup(&target, base, &[]));
            assert_eq!(run(&mut target).source_files_copied, 1);
            assert!(!check_custom_target_needs_backup(&target, base, &[]));
        }
    }

    #[test]
    fn additive_git_backup_copies_edits_with_preserved_timestamps() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&base).unwrap();
        let base_str = base.to_str().unwrap();
        let git = |args: &[&str]| {
            git_output(
                create_silent_command("git")
                    .current_dir(&src)
                    .args([
                        "-c",
                        "user.name=test",
                        "-c",
                        "user.email=test@example.invalid",
                        "-c",
                        "commit.gpgsign=false",
                    ])
                    .args(args),
            )
            .unwrap();
        };
        git(&["init", "-q"]);
        let mut state = BackupStateMap::new();
        let mut repo = crate::matcher::match_repositories(
            &[],
            &[inspect_git_repository(&src).unwrap()],
            &state,
            Some(base_str),
        )
        .pop()
        .unwrap();
        repo.sync_deletions = false;
        let file = src.join("data");
        let write = |bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            set_file_mtime(&file, FileTime::from_unix_time(1_700_000_000, 123_456_700)).unwrap();
        };
        let backup = |state: &mut BackupStateMap| {
            let result = perform_backup_single(&repo, base_str, &[], None, state);
            assert!(result.success, "{}", result.message);
            result.source_files_copied
        };
        write(b"one");
        assert_eq!(backup(&mut state), 1);
        write(b"two");
        assert_eq!(backup(&mut state), 1);
        write(b"tri");
        git(&["add", "data"]);
        assert_eq!(backup(&mut state), 1);
        write(b"end");
        git(&["add", "data"]);
        git(&["commit", "-qm", "committed edit"]);
        assert_eq!(backup(&mut state), 1);
        assert_eq!(backup(&mut state), 0);
        let (copy, _) = output_paths(&repo, &base, state.get(&repo.id)).unwrap();
        assert_eq!(fs::read(copy.join("data")).unwrap(), b"end");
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
            BackupOptions::default(),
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
            BackupOptions::default(),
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
            BackupOptions::default(),
            &|_| panic!("already confirmed"),
            |_, _, _, _, _| {},
        );
        assert!(second.success && !second.skipped, "{}", second.message);
        assert_eq!(second.retired_entries, 1);
        assert!(!dest.join("changed").exists());
        assert!(!check_custom_target_needs_backup(&target, base, &[]));
    }

    #[test]
    fn repeat_folder_sync_detects_edits_with_identical_size_and_mtime() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&base).unwrap();
        let file = src.join("data");
        let stamp = FileTime::from_unix_time(1_700_000_000, 123_456_700);
        fs::write(&file, b"old").unwrap();
        set_file_mtime(&file, stamp).unwrap();
        let mut target = custom_folder(&src);
        target.sync_deletions = true;
        let base = base.to_str().unwrap();
        let dest = resolve_custom_target_dest_root(&target, base).unwrap();
        let first =
            perform_backup_custom_target_with_progress(&mut target, base, &[], |_, _, _, _, _| {});
        assert!(first.success, "{}", first.message);
        fs::write(&file, b"new").unwrap();
        set_file_mtime(&file, stamp).unwrap();
        let updated = backup_custom_target(
            &mut target,
            base,
            BackupOptions {
                compare_contents: true,
                ..Default::default()
            },
            &|_| panic!("already confirmed"),
            |_, _, _, _, _| {},
        );
        assert!(updated.success, "{}", updated.message);
        assert_eq!(updated.source_files_copied, 1);
        assert_eq!(fs::read(dest.join("data")).unwrap(), b"new");
        let repeat =
            perform_backup_custom_target_with_progress(&mut target, base, &[], |_, _, _, _, _| {});
        assert!(repeat.success && repeat.skipped);
        assert_eq!(
            (
                repeat.files_checked,
                repeat.files_skipped,
                repeat.bytes_transferred
            ),
            (1, 1, 0)
        );
    }

    #[test]
    fn external_folder_is_rechecked_even_after_its_first_sync() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        fs::create_dir(&src).unwrap();
        let mut target = custom_folder(&src);
        target.sync_deletions = true;
        target.custom_destination = Some(temp.path().display().to_string());
        let dest = resolve_custom_target_dest_root(&target, "").unwrap();
        let first =
            perform_backup_custom_target_with_progress(&mut target, "", &[], |_, _, _, _, _| {});
        assert!(first.success, "{}", first.message);
        for i in 0..50 {
            fs::write(src.join(i.to_string()), b"source").unwrap();
        }
        let updated = backup_custom_target(
            &mut target,
            "",
            BackupOptions::default(),
            &|_| panic!("already confirmed"),
            |step, checked, _, copied, _| {
                if step == sync::RECHECKING && checked == 50 {
                    assert_eq!(copied, 0);
                    fs::write(dest.join("another-writer"), b"preserve").unwrap();
                }
            },
        );
        assert!(!updated.success);
        assert_eq!(fs::read(dest.join("another-writer")).unwrap(), b"preserve");
        assert!(!dest.join("0").exists());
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
            BackupOptions::default(),
            &|_| {
                fs::write(source.join("new-file"), b"appeared").unwrap();
                Ok(())
            },
            |_, _, _, _, _| {},
        );
        assert!(!unstable.success);
        assert!(dest.join("only-in-backup").is_file());
        assert!(dest.join("shape").is_file());

        let changed_during_preview = backup_custom_target(
            &mut target,
            base,
            BackupOptions::default(),
            &|_| {
                fs::write(dest.join("not-previewed"), b"appeared").unwrap();
                Ok(())
            },
            |_, _, _, _, _| {},
        );
        assert!(!changed_during_preview.success);
        assert_eq!(fs::read(dest.join("not-previewed")).unwrap(), b"appeared");
        assert!(dest.join("shape").is_file());

        let retry =
            perform_backup_custom_target_with_progress(&mut target, base, &[], |_, _, _, _, _| {});
        assert!(retry.success, "{}", retry.message);
        assert_eq!(fs::read(dest.join("shape/inside")).unwrap(), b"nested");
        assert!(!dest.join("only-in-backup").exists());
    }

    #[test]
    fn failed_parallel_copy_does_not_publish_a_partial_first_sync() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir_all(source.join("nested/empty")).unwrap();
        fs::create_dir(&base).unwrap();
        for i in 0..80 {
            fs::write(source.join(format!("{i:02}")), i.to_string()).unwrap();
        }
        let mut target = custom_folder(&source);
        target.sync_deletions = true;
        let base = base.to_str().unwrap();
        let dest = resolve_custom_target_dest_root(&target, base).unwrap();
        let failed = backup_custom_target(
            &mut target,
            base,
            BackupOptions::default(),
            &|_| {
                fs::remove_file(source.join("71")).unwrap();
                Ok(())
            },
            |_, _, _, _, _| {},
        );
        assert!(!failed.success);
        assert!(!dest.exists());
        assert!(target.sync_scope.is_none());
        assert!(fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .next()
            .is_none());

        let retry =
            perform_backup_custom_target_with_progress(&mut target, base, &[], |_, _, _, _, _| {});
        assert!(retry.success, "{}", retry.message);
        assert_eq!(retry.source_files_copied, 79);
        assert!(dest.join("nested/empty").is_dir());
        assert_eq!(fs::read(dest.join("79")).unwrap(), b"79");
    }

    #[test]
    fn confirmed_unchanged_sync_walks_the_source_only_once() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(source.join("file"), "same").unwrap();
        copy_file_safely(&source.join("file"), &destination.join("file")).unwrap();
        let scope = sync::folder_scope(&source, &destination, None).unwrap();
        let target = custom_folder(&source);
        use std::sync::atomic::{AtomicUsize, Ordering};
        let walks = AtomicUsize::new(0);
        let outcome = FolderSync {
            new_only: false,
            name: &target.name,
            source: &source,
            destination: &destination,
            managed_destination: false,
            previous_scope: Some(&scope),
            revision: None,
            compare_contents: false,
            verify_matching: false,
            journal: None,
            confirm: &|_| panic!("scope already confirmed"),
            catalog: None,
        }
        .run(
            || {
                walks.fetch_add(1, Ordering::Relaxed);
                custom_tree(&target, &destination, &[])
            },
            &mut CopyMetrics::default(),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(walks.load(Ordering::Relaxed), 1);
        assert_eq!(outcome.stats.skipped, 1);
        assert!(!outcome.changed);
    }

    #[test]
    fn many_small_files_are_saved_at_their_original_relative_paths() {
        let source = tempfile::tempdir().unwrap();
        let files: Vec<_> = (0..128)
            .map(|i| (PathBuf::from(format!("{}/{i}.txt", i % 8)), i.to_string()))
            .collect();
        for (path, content) in &files {
            let source_file = source.path().join(path);
            fs::create_dir_all(source_file.parent().unwrap()).unwrap();
            fs::write(source_file, content).unwrap();
        }

        for sync_deletions in [false, true] {
            let backup = tempfile::tempdir().unwrap();
            let base = backup.path().to_str().unwrap();
            let mut target = custom_folder(source.path());
            target.sync_deletions = sync_deletions;
            let result = perform_backup_custom_target_with_progress(
                &mut target,
                base,
                &[],
                |_, _, _, _, _| {},
            );
            assert!(result.success, "{}", result.message);
            assert_eq!(result.source_files_copied, files.len());
            let destination = resolve_custom_target_dest_root(&target, base).unwrap();
            for (path, content) in &files {
                assert_eq!(
                    &fs::read_to_string(destination.join(path)).unwrap(),
                    content
                );
            }
        }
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
        assert!(!repo_files_need_backup(
            &preserve,
            &dest,
            state.get(&preserve.id),
            true,
            BackupOptions::default(),
        ));
        let synced = current(&state);
        assert!(synced.remote_url.is_none());
        assert!(synced.sync_deletions);
        assert!(repo_files_need_backup(
            &synced,
            &dest,
            state.get(&synced.id),
            true,
            BackupOptions::default(),
        ));
        let synced = perform_backup_single_with_progress(
            &synced,
            dest_str,
            BackupOptions::default(),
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
        use crate::matcher::match_repositories;
        use crate::models::{GitHubRepo, RepoSyncStatus};

        let temp = tempfile::tempdir().unwrap();
        let remote = temp.path().join("origin");
        let destination = temp.path().join("backup with spaces");
        let backup_dest = destination.to_str().unwrap();
        fs::create_dir(&remote).unwrap();
        fs::create_dir(&destination).unwrap();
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
        git(&remote, &["branch", "new-default"]);
        git(&remote, &["tag", "-a", "release", "-m", "release"]);
        let github = [GitHubRepo {
            name: "test-repo".into(),
            owner: "test-owner".into(),
            clone_url: remote.to_str().unwrap().into(),
            ssh_url: String::new(),
            default_branch: "main".into(),
            is_private: false,
            is_archived: false,
            is_fork: false,
            updated_at: "2000-01-01T00:00:00Z".into(),
            visibility: "public".into(),
        }];
        let current = |state: &BackupStateMap| {
            match_repositories(&github, &[], state, Some(backup_dest))
                .pop()
                .unwrap()
        };
        let mut state = BackupStateMap::new();
        let repo = current(&state);
        assert_eq!(repo.status, RepoSyncStatus::BackupNeeded);
        let (_, mirror) = output_paths(&repo, &destination, None).unwrap();
        let result = perform_backup_single(&repo, backup_dest, &[], None, &mut state);
        assert!(result.success, "{}", result.message);
        assert_eq!(git(&remote, &["show-ref"]), git(&mirror, &["show-ref"]));

        let old_discovery = create_silent_command("git")
            .current_dir(&mirror)
            .env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")
            .args(["-c", "safe.directory=", "show-ref"])
            .output()
            .unwrap();
        assert!(!old_discovery.status.success());
        let explicit_refs = git_output(
            mirror_command(&mirror)
                .env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")
                .args(["-c", "safe.directory=", "show-ref"]),
        )
        .unwrap();
        assert_eq!(git(&remote, &["show-ref"]), explicit_refs);

        // A redundant fetch would overwrite FETCH_HEAD, even with identical refs.
        fs::write(mirror.join("FETCH_HEAD"), b"unchanged").unwrap();
        let unchanged = perform_backup_single(&current(&state), backup_dest, &[], None, &mut state);
        assert!(
            unchanged.success && unchanged.skipped,
            "{}",
            unchanged.message
        );
        assert!(!unchanged.bundle_created);
        assert_eq!(fs::read(mirror.join("FETCH_HEAD")).unwrap(), b"unchanged");
        // Switching the default branch alone changes no ref OID. A restored
        // clone must still check out the new default without downloading objects.
        git(&remote, &["switch", "new-default"]);
        let switched = perform_backup_single(&current(&state), backup_dest, &[], None, &mut state);
        assert!(
            switched.success && !switched.skipped,
            "{}",
            switched.message
        );
        assert_eq!(
            git(&mirror, &["symbolic-ref", "HEAD"]),
            git(&remote, &["symbolic-ref", "HEAD"])
        );
        assert_eq!(fs::read(mirror.join("FETCH_HEAD")).unwrap(), b"unchanged");
        let restored = temp.path().join("restored");
        git(
            temp.path(),
            &[
                "clone",
                mirror.to_str().unwrap(),
                restored.to_str().unwrap(),
            ],
        );
        assert_eq!(
            git(&restored, &["branch", "--show-current"]),
            git(&remote, &["branch", "--show-current"])
        );
        git(
            &remote,
            &["commit", "--allow-empty", "-m", "advance existing branch"],
        );
        let advanced = perform_backup_single(&current(&state), backup_dest, &[], None, &mut state);
        assert!(
            advanced.success && !advanced.skipped,
            "{}",
            advanced.message
        );
        assert_eq!(git(&remote, &["show-ref"]), git(&mirror, &["show-ref"]));
        git(&remote, &["branch", "-D", "old"]);
        git(&remote, &["commit", "--allow-empty", "-m", "second"]);
        let mut additive = current(&state);
        additive.sync_deletions = false;
        additive.set_needs_backup(true);
        let result = perform_backup_single(&additive, backup_dest, &[], None, &mut state);
        assert!(result.success, "{}", result.message);
        assert_ne!(git(&remote, &["show-ref"]), git(&mirror, &["show-ref"]));

        let result = perform_backup_single_with_progress(
            &current(&state),
            backup_dest,
            BackupOptions::default(),
            None,
            &mut state,
            &|preview| {
                assert_eq!(preview.items, ["refs/heads/old"]);
                Ok(())
            },
            |_, _, _, _, _| {},
        );
        assert!(result.success, "{}", result.message);
        assert_eq!(result.retired_entries, 1);
        assert_eq!(git(&remote, &["show-ref"]), git(&mirror, &["show-ref"]));
        let repo = current(&state);
        assert_eq!(repo.status, RepoSyncStatus::RemoteOnly);
        assert_eq!(
            repo.github_mirror_last_fetched.as_deref(),
            Some(result.timestamp.as_str())
        );
        assert!(!repo_files_need_backup(
            &repo,
            &destination,
            state.get(&repo.id),
            true,
            BackupOptions::default(),
        ));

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
