use crate::models::{
    BackupResult, BackupStateEntry, BackupStateMap, CustomBackupTarget, MatchedRepo,
};
use chrono::Local;
use filetime::{set_file_mtime, FileTime};
use glob::Pattern;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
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
struct CopyStats {
    checked: usize,
    skipped: usize,
    copied: usize,
    bytes: u64,
}

/// Copy through a temporary file so an interrupted backup never leaves a
/// truncated destination file. The final rename is atomic on the same volume.
fn copy_file_safely(src: &Path, dest: &Path) -> io::Result<u64> {
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"))?;
    fs::create_dir_all(parent)?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let file_name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = parent.join(format!(".{file_name}.repoharbor-{nonce}.part"));

    let result = (|| {
        let bytes = fs::copy(src, &temp)?;
        if let Ok(meta) = fs::metadata(src) {
            let _ = set_file_mtime(&temp, FileTime::from_last_modification_time(&meta));
        }

        install_temp_file(&temp, dest)?;

        let written = fs::metadata(dest)?.len();
        if written != bytes {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("copied size mismatch: expected {bytes}, got {written}"),
            ));
        }
        Ok(bytes)
    })();

    if result.is_err() {
        let _ = remove_file_safely(&temp);
    }
    result
}

fn install_temp_file(temp: &Path, dest: &Path) -> io::Result<()> {
    let old = dest.with_file_name(format!(
        ".{}.repoharbor-old-{}",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let had_old = dest.exists();
    if had_old {
        fs::rename(dest, &old)?;
    }
    if let Err(error) = fs::rename(temp, dest) {
        if had_old {
            let _ = fs::rename(&old, dest);
        }
        return Err(error);
    }
    if had_old {
        let _ = remove_file_safely(&old);
    }
    Ok(())
}

fn remove_file_safely(path: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::metadata(path) {
        if meta.permissions().readonly() {
            let mut perms = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    fs::remove_file(path)
}

fn remove_dir_all_safely(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in WalkDir::new(dir).into_iter().filter_map(|e| e.ok()) {
        if let Ok(meta) = fs::metadata(entry.path()) {
            if meta.permissions().readonly() {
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
        |_| {},
    )
}

/// ステップ進捗コールバック付きの単一リポジトリバックアップ実行
pub fn perform_backup_single_with_progress<F>(
    repo: &MatchedRepo,
    backup_dest: &str,
    custom_excludes: &[String],
    github_token: Option<&str>,
    state_map: &mut BackupStateMap,
    on_step: F,
) -> BackupResult
where
    F: Fn(&str),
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

    on_step("バックアップ初期化中...");

    let repos_dir = dest_path.join("Repositories").join(&repo.name);
    let mirrors_dir = dest_path.join("GitMirror");
    let logs_dir = dest_path.join("Logs");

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

    let bundle_path_check = mirrors_dir.join(format!("{}.bundle", repo.name));
    let mirror_git_check = mirrors_dir.join(format!("{}.git", repo.name));
    let target_exists = (repos_dir.exists()
        && repos_dir
            .read_dir()
            .map_or(false, |mut i| i.next().is_some()))
        || bundle_path_check.exists()
        || mirror_git_check.exists();

    // 最新状態かつ出力が存在する場合はスキップ
    if !repo.needs_backup && target_exists {
        on_step("最新状態のためスキップ");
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
    let compiled_patterns: Vec<Pattern> = custom_excludes
        .iter()
        .filter_map(|p| Pattern::new(p).ok())
        .collect();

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

    if let Some(ref local_path_str) = repo.local_path {
        let local_path = Path::new(local_path_str);
        if local_path.exists() {
            // ローカルバックアップ用ディレクトリを作成
            if let Err(error) = fs::create_dir_all(&repos_dir) {
                result.success = false;
                result.message = format!("repository backup folder could not be created: {error}");
            }

            // 1. ローカルソースコードの差分コピー
            on_step("ソースファイルコピー中...");
            match copy_local_source_files(local_path, &repos_dir, &compiled_patterns) {
                Ok(stats) => {
                    result.source_files_copied = stats.copied;
                    result.files_checked = stats.checked;
                    result.files_skipped = stats.skipped;
                    result.bytes_transferred = stats.bytes;
                }
                Err(e) => {
                    result.success = false;
                    result
                        .message
                        .push_str(&format!("ソースファイルコピー失敗: {}; ", e));
                }
            }

            // 2. git bundle による Git 履歴バックアップ
            on_step("Git bundle 生成中...");
            let bundle_name = format!("{}.bundle", repo.name);
            let bundle_path = mirrors_dir.join(&bundle_name);

            match create_git_bundle(local_path, &bundle_path) {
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
        } else {
            result.success = false;
            result
                .message
                .push_str("指定されたローカルパスが存在しません。");
        }
    } else if let Some(ref remote_url) = repo.remote_url {
        // ローカル無し: git clone --mirror または git remote update
        on_step("リモートミラー同期中...");
        let mirror_repo_dir = mirrors_dir.join(format!("{}.git", repo.name));
        match sync_remote_mirror(remote_url, &mirror_repo_dir, github_token) {
            Ok(_) => {
                result.bundle_created = true;
                bundle_rel_path = Some(format!("GitMirror/{}.git", repo.name));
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
            head: repo.head_sha.clone(),
            last_backup: Some(timestamp.clone()),
            source: if repo.local_path.is_some() {
                "Local".to_string()
            } else {
                "GitHub".to_string()
            },
            bundle: bundle_rel_path,
            repo_dir: Some(format!("Repositories/{}", repo.name)),
        };
        state_map.insert(repo.name.clone(), entry);
    }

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
) -> Result<CopyStats, String> {
    let mut files_to_copy: Vec<PathBuf> = Vec::new();
    let mut seen = HashSet::new();
    let mut force_copy = HashSet::new();

    // 1. git ls-files で追跡対象ファイル一覧を取得
    let mut cmd = create_silent_command("git");
    cmd.current_dir(src_dir).args(["ls-files", "-z"]);
    let tracked_output = cmd
        .output()
        .map_err(|e| format!("git ls-files failed: {e}"))?;
    if !tracked_output.status.success() {
        return Err(String::from_utf8_lossy(&tracked_output.stderr)
            .trim()
            .to_string());
    }
    for rel in tracked_output.stdout.split(|b| *b == 0) {
        if !rel.is_empty() {
            let path = PathBuf::from(String::from_utf8_lossy(rel).as_ref());
            if seen.insert(path.clone()) {
                files_to_copy.push(path);
            }
        }
    }

    // 2. .gitignore を尊重しつつ変更・未追跡ファイルを取得する。
    // 変更ファイルは時刻の粒度が粗いファイルシステムでも必ず更新する。
    let mut cmd = create_silent_command("git");
    cmd.current_dir(src_dir).args([
        "ls-files",
        "--modified",
        "--others",
        "--exclude-standard",
        "-z",
    ]);
    let untracked_output = cmd
        .output()
        .map_err(|e| format!("git ls-files (untracked) failed: {e}"))?;
    if !untracked_output.status.success() {
        return Err(String::from_utf8_lossy(&untracked_output.stderr)
            .trim()
            .to_string());
    }
    for rel in untracked_output.stdout.split(|b| *b == 0) {
        if !rel.is_empty() {
            let path = PathBuf::from(String::from_utf8_lossy(rel).as_ref());
            force_copy.insert(path.clone());
            if seen.insert(path.clone()) {
                files_to_copy.push(path);
            }
        }
    }

    let mut stats = CopyStats::default();
    let mut errors = Vec::new();

    for rel_path in files_to_copy {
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

        stats.checked += 1;

        let full_src = src_dir.join(&rel_path);
        let full_dest = dest_dir.join(&rel_path);

        if full_src.is_file() {
            if force_copy.contains(&rel_path) || should_copy_file(&full_src, &full_dest) {
                match copy_file_safely(&full_src, &full_dest) {
                    Ok(bytes) => {
                        stats.copied += 1;
                        stats.bytes += bytes;
                    }
                    Err(e) => errors.push(format!("{}: {}", full_src.display(), e)),
                }
            } else {
                stats.skipped += 1;
            }
        }
    }

    if errors.is_empty() {
        Ok(stats)
    } else {
        Err(format!(
            "{} file(s) could not be copied: {}",
            errors.len(),
            errors.join("; ")
        ))
    }
}

/// サイズと更新日時による差分比較 (一致すればコピー不要)
pub fn should_copy_file(src: &Path, dest: &Path) -> bool {
    let dest_meta = match fs::metadata(dest) {
        Ok(m) => m,
        Err(_) => return true,
    };

    let src_meta = match fs::metadata(src) {
        Ok(m) => m,
        Err(_) => return true,
    };

    if src_meta.len() != dest_meta.len() {
        return true;
    }

    match (src_meta.modified(), dest_meta.modified()) {
        (Ok(s), Ok(d)) => {
            // FAT32等の外付けドライブでは更新日時の分解能が2秒単位になるため、
            // サイズが完全に一致し、かつ差が2秒未満の場合は同一と判定して無駄な再コピーを回避
            if let Ok(diff) = s.duration_since(d) {
                diff.as_secs() >= 2
            } else {
                false
            }
        }
        _ => true,
    }
}

/// `git bundle create <bundle_path> --all` による Git 履歴バックアップ
fn create_git_bundle(repo_dir: &Path, bundle_path: &Path) -> Result<(), String> {
    let temp_bundle = bundle_path.with_extension("bundle.part");
    let _ = fs::remove_file(&temp_bundle);
    let mut cmd = create_silent_command("git");
    cmd.current_dir(repo_dir).args(&[
        "bundle",
        "create",
        temp_bundle.to_str().unwrap_or_default(),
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
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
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
fn sync_remote_mirror(
    remote_url: &str,
    mirror_dir: &Path,
    token: Option<&str>,
) -> Result<(), String> {
    let mut cmd = create_silent_command("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0");

    // GitHub token が提供されている場合、Smart HTTP 用に Basic 認証ヘッダーを付与
    // (GitHub Git HTTP プロトコルは Bearer ではなく Basic <base64("x-access-token:<token>")> を要求)
    if let Some(t) = token {
        let t_clean = t.trim();
        if !t_clean.is_empty()
            && (remote_url.starts_with("https://") || remote_url.starts_with("http://"))
        {
            let credentials = format!("x-access-token:{}", t_clean);
            let encoded = base64_encode(credentials.as_bytes());
            cmd.arg("-c");
            cmd.arg(format!(
                "http.extraHeader=AUTHORIZATION: Basic {}",
                encoded
            ));
        }
    }

    if mirror_dir.is_dir() {
        cmd.current_dir(mirror_dir).args(&["remote", "update"]);
        let output = cmd
            .output()
            .map_err(|e| format!("git remote update エラー: {}", e))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).to_string())
        }
    } else {
        if let Some(parent) = mirror_dir.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let partial_dir = mirror_dir.with_file_name(format!(
            ".{}.partial-{}",
            mirror_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("mirror"),
            std::process::id()
        ));
        let _ = remove_dir_all_safely(&partial_dir);
        cmd.args(&[
            "clone",
            "--mirror",
            remote_url,
            partial_dir.to_str().unwrap_or_default(),
        ]);
        let output = cmd
            .output()
            .map_err(|e| format!("git clone --mirror エラー: {}", e))?;
        if output.status.success() {
            if let Err(e) = fs::rename(&partial_dir, mirror_dir) {
                let _ = remove_dir_all_safely(&partial_dir);
                Err(format!("mirror replacement failed: {e}"))
            } else {
                Ok(())
            }
        } else {
            let _ = remove_dir_all_safely(&partial_dir);
            Err(String::from_utf8_lossy(&output.stderr).to_string())
        }
    }
}

/// カスタムターゲットの保存先ディレクトリを決定
/// 個別保存先が指定されている場合はそれを優先
/// - フォルダの場合: <custom_destination>/<target.name>
/// - 単一ファイルの場合: <custom_destination>
/// 個別保存先がない場合は共通保存先を使用: <global_backup_dest>/Files/<category>/<target.name>
pub fn resolve_custom_target_dest_root(
    target: &CustomBackupTarget,
    global_backup_dest: &str,
) -> Option<PathBuf> {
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

/// カスタムターゲット (ファイル or フォルダ) を差分バックアップ
pub fn perform_backup_custom_target_with_progress<F>(
    target: &mut CustomBackupTarget,
    backup_dest: &str,
    global_excludes: &[String],
    mut on_step: F,
) -> BackupResult
where
    F: FnMut(&str, usize, usize, usize, u64),
{
    let timestamp = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    let dest_root = match resolve_custom_target_dest_root(target, backup_dest) {
        Some(d) => d,
        None => {
            return BackupResult {
                repo_name: target.name.clone(),
                success: false,
                skipped: false,
                message: "バックアップ保存先が設定されていません。共通設定または個別保存先を指定してください。".to_string(),
                timestamp,
                target_type: "CustomTarget".to_string(),
                ..Default::default()
            };
        }
    };

    let base_dest_to_check = if let Some(ref custom) = target.custom_destination {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            Path::new(trimmed)
        } else {
            Path::new(backup_dest)
        }
    } else {
        Path::new(backup_dest)
    };

    if !base_dest_to_check.exists() {
        return BackupResult {
            repo_name: target.name.clone(),
            success: false,
            skipped: false,
            message: format!(
                "保存先ディレクトリ ({}) が存在しません。外付けドライブの接続を確認してください。",
                base_dest_to_check.display()
            ),
            timestamp,
            target_type: "CustomTarget".to_string(),
            ..Default::default()
        };
    }

    let src_path = Path::new(&target.path);
    if target.source_paths.is_empty() && !src_path.exists() {
        return BackupResult {
            repo_name: target.name.clone(),
            success: false,
            skipped: false,
            message: format!("指定された対象パス ({}) が存在しません。", target.path),
            timestamp,
            target_type: "CustomTarget".to_string(),
            ..Default::default()
        };
    }

    on_step("差分検査を準備中...", 0, 0, 0, 0);

    if let Err(e) = fs::create_dir_all(&dest_root) {
        return BackupResult {
            repo_name: target.name.clone(),
            success: false,
            skipped: false,
            message: format!("backup destination could not be created: {e}"),
            timestamp,
            target_type: "CustomTarget".to_string(),
            ..Default::default()
        };
    }
    let logs_dir = if !backup_dest.trim().is_empty() {
        Path::new(backup_dest).join("Logs")
    } else {
        base_dest_to_check.join("Logs")
    };
    let _ = fs::create_dir_all(&logs_dir);

    // 除外パターンのコンパイル (グローバル除外 + ターゲット固有除外)
    let mut compiled_patterns: Vec<Pattern> = Vec::new();
    for p in global_excludes.iter().chain(target.custom_excludes.iter()) {
        if let Ok(pat) = Pattern::new(p) {
            compiled_patterns.push(pat);
        }
    }

    let mut files_checked = 0;
    let mut files_skipped = 0;
    let mut files_copied = 0;
    let mut bytes_transferred: u64 = 0;
    let mut final_backup_path = dest_root.to_string_lossy().to_string();

    if !target.is_directory && !target.source_paths.is_empty() {
        final_backup_path = dest_root.to_string_lossy().to_string();
        on_step("ファイル差分確認中...", target.source_paths.len(), 0, 0, 0);
        for (index, source) in target.source_paths.iter().enumerate() {
            let source_path = Path::new(source);
            files_checked += 1;
            let fallback_name = source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let file_name = target
                .source_names
                .get(index)
                .filter(|name| !name.trim().is_empty())
                .map(String::as_str)
                .unwrap_or(&fallback_name);
            let dest_file = dest_root.join(file_name);
            if should_copy_file(source_path, &dest_file) {
                match copy_file_safely(source_path, &dest_file) {
                    Ok(bytes) => {
                        files_copied += 1;
                        bytes_transferred += bytes;
                    }
                    Err(e) => {
                        return BackupResult {
                            repo_name: target.name.clone(),
                            success: false,
                            skipped: false,
                            message: format!("file copy failed ({}): {}", source, e),
                            timestamp,
                            target_type: "CustomTarget".to_string(),
                            files_checked,
                            source_files_copied: files_copied,
                            bytes_transferred,
                            ..Default::default()
                        }
                    }
                }
            } else {
                files_skipped += 1;
            }
        }
    } else if !target.is_directory {
        // 単一ファイルのバックアップ
        files_checked = 1;
        let file_name = src_path.file_name().unwrap_or_default();
        let dest_file = dest_root.join(file_name);
        final_backup_path = dest_file.to_string_lossy().to_string();

        on_step("ファイル差分検査中...", 1, 0, 0, 0);

        if should_copy_file(src_path, &dest_file) {
            match copy_file_safely(src_path, &dest_file) {
                Ok(bytes) => {
                    files_copied = 1;
                    bytes_transferred = bytes;
                }
                Err(e) => {
                    return BackupResult {
                        repo_name: target.name.clone(),
                        success: false,
                        skipped: false,
                        message: format!("ファイルコピー失敗: {}", e),
                        timestamp,
                        target_type: "CustomTarget".to_string(),
                        ..Default::default()
                    };
                }
            }
        } else {
            files_skipped = 1;
        }
    } else {
        // フォルダ全体の再帰的差分バックアップ (ディレクトリ枝刈り付き)
        let walker = WalkDir::new(src_path)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if !e.file_type().is_dir() {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                let lower = name.to_lowercase();
                if lower == ".git"
                    || lower == "node_modules"
                    || lower == "target"
                    || lower == ".venv"
                    || lower == "venv"
                    || lower == "vendor"
                    || lower == ".cargo"
                    || lower == "$recycle.bin"
                    || lower == "system volume information"
                {
                    return false;
                }
                if let Ok(rel) = e.path().strip_prefix(src_path) {
                    if !rel.as_os_str().is_empty() {
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        let rel_dir_str = format!("{}/", rel_str);
                        if compiled_patterns.iter().any(|p| p.matches(&rel_str) || p.matches(&rel_dir_str)) {
                            return false;
                        }
                    }
                }
                true
            });
        for entry in walker.filter_map(|e| e.ok()) {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                continue;
            }

            let rel_path = match entry_path.strip_prefix(src_path) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let rel_str = rel_path.to_string_lossy().replace('\\', "/");

            // 除外パターンの検査
            if compiled_patterns.iter().any(|p| p.matches(&rel_str)) {
                continue;
            }

            files_checked += 1;
            let dest_file = dest_root.join(rel_path);

            if should_copy_file(entry_path, &dest_file) {
                match copy_file_safely(entry_path, &dest_file) {
                    Ok(bytes) => {
                        files_copied += 1;
                        bytes_transferred += bytes;
                    }
                    Err(e) => {
                        return BackupResult {
                            repo_name: target.name.clone(),
                            success: false,
                            skipped: false,
                            message: format!("file copy failed ({}): {}", entry_path.display(), e),
                            timestamp: timestamp.clone(),
                            target_type: "CustomTarget".to_string(),
                            files_checked,
                            files_skipped,
                            source_files_copied: files_copied,
                            bytes_transferred,
                            ..Default::default()
                        };
                    }
                }
            } else {
                files_skipped += 1;
            }

            if files_checked % 50 == 0 {
                let msg = format!(
                    "検査中... (全{}件中 {}件スキップ, {}件更新)",
                    files_checked, files_skipped, files_copied
                );
                on_step(
                    &msg,
                    files_checked,
                    files_skipped,
                    files_copied,
                    bytes_transferred,
                );
            }
        }
    }

    let is_skipped = files_copied == 0 && files_checked > 0;
    let mb_copied = (bytes_transferred as f64) / (1024.0 * 1024.0);

    let message = if is_skipped {
        format!(
            "差分なし（全{}件メタデータ一致のためI/Oゼロでスキップ）",
            files_checked
        )
    } else {
        format!(
            "差分バックアップ完了: {}件検査（{}件スキップ / {}件コピー {:.2} MB）",
            files_checked, files_skipped, files_copied, mb_copied
        )
    };

    // ターゲット情報の更新
    target.last_backup = Some(timestamp.clone());
    target.last_copied_files = files_copied;
    target.last_total_files = files_checked;
    target.last_bytes_copied = bytes_transferred;
    target.last_status = Some(if is_skipped {
        "Skipped".to_string()
    } else {
        "Success".to_string()
    });
    target.needs_backup = false;
    target.backup_path = Some(final_backup_path);

    // ログ書き込み
    let log_file = logs_dir.join(format!("backup_{}.log", Local::now().format("%Y%m%d")));
    let log_entry = format!(
        "[{}] Target: {}, Type: CustomTarget, Category: {}, Status: {}, Checked: {}, Skipped: {}, Copied: {}, Bytes: {}, Message: {}\n",
        timestamp,
        target.name,
        target.category,
        if is_skipped { "SKIPPED" } else { "SUCCESS" },
        files_checked,
        files_skipped,
        files_copied,
        bytes_transferred,
        message
    );
    let _ = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file)
        .and_then(|mut f| std::io::Write::write_all(&mut f, log_entry.as_bytes()));

    BackupResult {
        repo_name: target.name.clone(),
        success: true,
        skipped: is_skipped,
        message,
        source_files_copied: files_copied,
        bundle_created: false,
        timestamp,
        target_type: "CustomTarget".to_string(),
        files_checked,
        files_skipped,
        bytes_transferred,
    }
}

/// カスタムターゲットに変更があるか (要バックアップか) を高速判定
pub fn check_custom_target_needs_backup(
    target: &CustomBackupTarget,
    backup_dest: &str,
    global_excludes: &[String],
) -> bool {
    let dest_root = match resolve_custom_target_dest_root(target, backup_dest) {
        Some(d) => d,
        None => return true,
    };
    let src_path = Path::new(&target.path);
    if !src_path.exists() {
        return false;
    }
    if !dest_root.exists() {
        return true;
    }

    if !target.source_paths.is_empty() {
        for (index, source) in target.source_paths.iter().enumerate() {
            let source_path = Path::new(source);
            if !source_path.exists() {
                continue;
            }
            let fallback_name = source_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let file_name = target
                .source_names
                .get(index)
                .filter(|name| !name.trim().is_empty())
                .map(String::as_str)
                .unwrap_or(&fallback_name);
            if should_copy_file(source_path, &dest_root.join(file_name)) {
                return true;
            }
        }
        return false;
    }

    if !target.is_directory {
        let file_name = src_path.file_name().unwrap_or_default();
        let dest_file = dest_root.join(file_name);
        return should_copy_file(src_path, &dest_file);
    }

    let mut patterns: Vec<Pattern> = Vec::new();
    for p in global_excludes.iter().chain(target.custom_excludes.iter()) {
        if let Ok(pat) = Pattern::new(p) {
            patterns.push(pat);
        }
    }

    let walker = WalkDir::new(src_path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if !e.file_type().is_dir() {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            let lower = name.to_lowercase();
            if lower == ".git"
                || lower == "node_modules"
                || lower == "target"
                || lower == ".venv"
                || lower == "venv"
                || lower == "vendor"
                || lower == ".cargo"
                || lower == "$recycle.bin"
                || lower == "system volume information"
            {
                return false;
            }
            if let Ok(rel) = e.path().strip_prefix(src_path) {
                if !rel.as_os_str().is_empty() {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    let rel_dir_str = format!("{}/", rel_str);
                    if patterns.iter().any(|p| p.matches(&rel_str) || p.matches(&rel_dir_str)) {
                        return false;
                    }
                }
            }
            true
        });

    for entry in walker.filter_map(|e| e.ok()) {
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(src_path) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if patterns.iter().any(|p| p.matches(&rel_str)) {
                    continue;
                }
                let dest_file = dest_root.join(rel);
                if should_copy_file(entry.path(), &dest_file) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    #[test]
    fn test_differential_copy_and_zero_io_skip() {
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

        // 2. 変更なし状態での2回目バックアップ: 全件スキップ（I/Oゼロ）されること
        let res2 = perform_backup_custom_target_with_progress(
            &mut target,
            &backup_dest.to_string_lossy(),
            &[],
            |_, _, _, _, _| {},
        );

        assert!(res2.success);
        assert!(res2.skipped);
        assert_eq!(res2.source_files_copied, 0);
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
