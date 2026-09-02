use crate::models::{BackupResult, BackupStateEntry, BackupStateMap, MatchedRepo};
use chrono::Local;
use glob::Pattern;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
                    copy_count += 1;
                }
            }
        }
    }

    Ok(copy_count)
}

/// サイズと更新日時による差分比較 (一致すればコピー不要)
fn should_copy_file(src: &Path, dest: &Path) -> bool {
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
