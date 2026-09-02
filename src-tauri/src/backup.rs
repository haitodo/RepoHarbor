use crate::models::{
    BackupResult, BackupStateEntry, BackupStateMap, CustomBackupTarget, MatchedRepo,
};
use chrono::Local;
use filetime::{set_file_mtime, FileTime};
use glob::Pattern;
use std::fs;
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

    let _ = fs::create_dir_all(&mirrors_dir);
    let _ = fs::create_dir_all(&logs_dir);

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
            timestamp,
            repo.name,
            result.message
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
            let _ = fs::create_dir_all(&repos_dir);

            // 1. ローカルソースコードの差分コピー
            on_step("ソースファイルコピー中...");
            match copy_local_source_files(local_path, &repos_dir, &compiled_patterns) {
                Ok(count) => {
                    result.source_files_copied = count;
                }
                Err(e) => {
                    result.success = false;
                    result.message.push_str(&format!("ソースファイルコピー失敗: {}; ", e));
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
                    result.message.push_str(&format!("Git bundle 生成失敗: {}; ", e));
                }
            }
        } else {
            result.success = false;
            result.message.push_str("指定されたローカルパスが存在しません。");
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
                result.message.push_str(&format!("リモートミラー取得失敗: {}; ", e));
            }
        }
    } else {
        result.success = false;
        result.message = "ローカルパスもリモートURLもありません。".to_string();
    }

    if result.success {
        if result.message.is_empty() {
            if result.source_files_copied > 0 {
                result.message = format!("正常にバックアップされました。（新規・更新ファイル: {}件）", result.source_files_copied);
            } else if result.bundle_created {
                result.message = "正常にバックアップされました。（ソース変更なし / Git bundle更新）".to_string();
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
        "[{}] Repo: {}, Status: {}, Copied: {} files, Bundle: {}, Message: {}\n",
        timestamp,
        repo.name,
        status_str,
        result.source_files_copied,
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
) -> Result<usize, String> {
    let mut files_to_copy: Vec<PathBuf> = Vec::new();

    // 1. git ls-files で追跡対象ファイル一覧を取得
    let mut cmd = create_silent_command("git");
    cmd.current_dir(src_dir).args(&["ls-files"]);
    if let Ok(output) = cmd.output() {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                let rel = line.trim();
                if !rel.is_empty() {
                    files_to_copy.push(PathBuf::from(rel));
                }
            }
        }
    }

    // 2. git status --porcelain で未追跡 (??) ファイルを取得
    let mut cmd = create_silent_command("git");
    cmd.current_dir(src_dir).args(&["status", "--porcelain"]);
    if let Ok(output) = cmd.output() {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            for line in text.lines() {
                if line.starts_with("?? ") {
                    let rel = line[3..].trim().trim_matches('"');
                    if !rel.is_empty() {
                        files_to_copy.push(PathBuf::from(rel));
                    }
                }
            }
        }
    }

    let mut copy_count = 0;

    for rel_path in files_to_copy {
        let rel_str = rel_path.to_string_lossy().replace('\\', "/");

        // カスタム除外パターンのチェック
        let is_excluded = exclude_patterns.iter().any(|p| p.matches(&rel_str));
        if is_excluded {
            continue;
        }

        let full_src = src_dir.join(&rel_path);
        let full_dest = dest_dir.join(&rel_path);

        if full_src.is_file() {
            if should_copy_file(&full_src, &full_dest) {
                if let Some(parent) = full_dest.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::copy(&full_src, &full_dest).is_ok() {
                    if let Ok(meta) = fs::metadata(&full_src) {
                        let _ = set_file_mtime(&full_dest, FileTime::from_last_modification_time(&meta));
                    }
                    copy_count += 1;
                }
            }
        }
    }

    Ok(copy_count)
}

/// サイズと更新日時による差分比較 (一致すればコピー不要)
pub fn should_copy_file(src: &Path, dest: &Path) -> bool {
    if !dest.exists() {
        return true;
    }

    let src_meta = match fs::metadata(src) {
        Ok(m) => m,
        Err(_) => return true,
    };

    let dest_meta = match fs::metadata(dest) {
        Ok(m) => m,
        Err(_) => return true,
    };

    if src_meta.len() != dest_meta.len() {
        return true;
    }

    let src_mtime = src_meta.modified().ok();
    let dest_mtime = dest_meta.modified().ok();

    match (src_mtime, dest_mtime) {
        (Some(s), Some(d)) => s > d,
        _ => true,
    }
}

/// `git bundle create <bundle_path> --all` による Git 履歴バックアップ
fn create_git_bundle(repo_dir: &Path, bundle_path: &Path) -> Result<(), String> {
    let mut cmd = create_silent_command("git");
    cmd.current_dir(repo_dir).args(&[
        "bundle",
        "create",
        bundle_path.to_str().unwrap_or_default(),
        "--all",
    ]);

    let output = cmd
        .output()
        .map_err(|e| format!("git bundle コマンド起動エラー: {}", e))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

/// ローカル無しリポジトリに対する `git clone --mirror` または `git remote update`
fn sync_remote_mirror(
    remote_url: &str,
    mirror_dir: &Path,
    token: Option<&str>,
) -> Result<(), String> {
    let mut cmd = create_silent_command("git");

    // GitHub token が提供されている場合、HTTPリクエストヘッダーに安全に付与
    if let Some(t) = token {
        let t_clean = t.trim();
        if !t_clean.is_empty()
            && (remote_url.starts_with("https://") || remote_url.starts_with("http://"))
        {
            cmd.arg("-c");
            cmd.arg(format!(
                "http.extraHeader=AUTHORIZATION: bearer {}",
                t_clean
            ));
        }
    }

    if mirror_dir.exists() {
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
        cmd.args(&[
            "clone",
            "--mirror",
            remote_url,
            mirror_dir.to_str().unwrap_or_default(),
        ]);
        let output = cmd
            .output()
            .map_err(|e| format!("git clone --mirror エラー: {}", e))?;
        if output.status.success() {
            Ok(())
        } else {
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
                Some(p.to_path_buf())
            };
        }
    }

    let global_trimmed = global_backup_dest.trim();
    if !global_trimmed.is_empty() {
        let p = Path::new(global_trimmed)
            .join("Files")
            .join(&target.category)
            .join(&target.name);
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
            message: format!("保存先ディレクトリ ({}) が存在しません。外付けドライブの接続を確認してください。", base_dest_to_check.display()),
            timestamp,
            target_type: "CustomTarget".to_string(),
            ..Default::default()
        };
    }

    let src_path = Path::new(&target.path);
    if !src_path.exists() {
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

    let _ = fs::create_dir_all(&dest_root);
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

    if !target.is_directory {
        // 単一ファイルのバックアップ
        files_checked = 1;
        let file_name = src_path.file_name().unwrap_or_default();
        let dest_file = dest_root.join(file_name);
        final_backup_path = dest_file.to_string_lossy().to_string();

        on_step("ファイル差分検査中...", 1, 0, 0, 0);

        if should_copy_file(src_path, &dest_file) {
            if let Some(parent) = dest_file.parent() {
                let _ = fs::create_dir_all(parent);
            }
            match fs::copy(src_path, &dest_file) {
                Ok(bytes) => {
                    files_copied = 1;
                    bytes_transferred = bytes;
                    if let Ok(m) = fs::metadata(src_path) {
                        let _ = set_file_mtime(&dest_file, FileTime::from_last_modification_time(&m));
                    }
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
        // フォルダ全体の再帰的差分バックアップ
        let walker = WalkDir::new(src_path).follow_links(false);
        for entry in walker.into_iter().filter_map(|e| e.ok()) {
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
                if let Some(parent) = dest_file.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                match fs::copy(entry_path, &dest_file) {
                    Ok(bytes) => {
                        files_copied += 1;
                        bytes_transferred += bytes;
                        if let Ok(m) = fs::metadata(entry_path) {
                            let _ = set_file_mtime(&dest_file, FileTime::from_last_modification_time(&m));
                        }
                    }
                    Err(e) => {
                        eprintln!("ファイルコピーエラー ({}): {}", entry_path.display(), e);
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
                on_step(&msg, files_checked, files_skipped, files_copied, bytes_transferred);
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

    for entry in WalkDir::new(src_path).follow_links(false).into_iter().filter_map(|e| e.ok()) {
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
        let temp_dir = std::env::temp_dir().join(format!("repoharbor_test_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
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

        File::create(&file1).unwrap().write_all(b"Hello RepoHarbor 1").unwrap();
        File::create(&file2).unwrap().write_all(b"Hello RepoHarbor 2").unwrap();
        File::create(&file3).unwrap().write_all(b"Hello Nested 3").unwrap();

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
        assert_eq!(res3.source_files_copied, 1, "変更された1件のみがコピーされること");
        assert_eq!(res3.files_skipped, 2, "変更のない2件はスキップされること");

        // クリーンアップ
        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn test_single_file_differential_backup() {
        let temp_dir = std::env::temp_dir().join(format!("repoharbor_test_file_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let src_file = temp_dir.join("important.env");
        let backup_dest = temp_dir.join("backup");

        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&backup_dest).unwrap();

        File::create(&src_file).unwrap().write_all(b"SECRET_KEY=12345").unwrap();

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
        let temp_dir = std::env::temp_dir().join(format!("repoharbor_test_custom_dest_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let src_dir = temp_dir.join("work_docs");
        let dedicated_dest = temp_dir.join("my_dedicated_usb_drive");

        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dedicated_dest).unwrap();

        let doc1 = src_dir.join("contract.pdf");
        File::create(&doc1).unwrap().write_all(b"CONFIDENTIAL CONTRACT DATA").unwrap();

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
        assert!(expected_saved_file.exists(), "指定した個別フォルダ内にファイルが保存されていること");

        // 差分確認: 変更がなければ needs_backup は false
        let needs_more = check_custom_target_needs_backup(&target, "", &[]);
        assert!(!needs_more, "最新状態のためバックアップ不要と判定されること");

        // クリーンアップ
        let _ = fs::remove_dir_all(temp_dir);
    }
}
