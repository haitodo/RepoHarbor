use crate::models::LocalRepo;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

/// Windows環境でコマンド実行時にウィンドウがポップアップしないようにするフラグ
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// ヘルパー関数: Command のウィンドウ表示を抑制
fn create_silent_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// ローカル指定パス一覧からGitリポジトリを再帰的に検索
pub fn scan_local_repositories(roots: &[String]) -> Vec<LocalRepo> {
    scan_local_repositories_with_cache(roots, &[])
}

/// キャッシュ保護機能付きローカルリポジトリ検索
pub fn scan_local_repositories_with_cache(
    roots: &[String],
    existing_cache: &[LocalRepo],
) -> Vec<LocalRepo> {
    let mut repo_dirs: Vec<PathBuf> = Vec::new();
    let mut inaccessible_roots: Vec<String> = Vec::new();

    for root_str in roots {
        let root = Path::new(root_str);
        if !root.exists() || !root.is_dir() {
            inaccessible_roots.push(root_str.clone());
            continue;
        }

        // WalkDir を使用してリポジトリ探索 (.git 内部や巨大キャッシュフォルダはスキップ)
        let walker = WalkDir::new(root)
            .max_depth(8)
            .into_iter()
            .filter_entry(|e| {
                if !e.file_type().is_dir() {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                let lower = name.to_lowercase();
                // .git フォルダの内部は再帰走査しない
                if lower == ".git" {
                    return false;
                }
                // 依存関係やビルド生成物、システムフォルダは走査スキップ
                lower != "node_modules"
                    && lower != "target"
                    && lower != ".venv"
                    && lower != "venv"
                    && lower != "vendor"
                    && lower != ".cargo"
                    && lower != ".rustup"
                    && lower != "$recycle.bin"
                    && lower != "system volume information"
            });

        for entry in walker.filter_map(|e| e.ok()) {
            if entry.file_type().is_dir() {
                // ディレクトリ直下に .git が存在するか確認
                if entry.path().join(".git").exists() {
                    repo_dirs.push(entry.path().to_path_buf());
                }
            }
        }
    }

    // 重複パスの除外
    repo_dirs.sort();
    repo_dirs.dedup();

    // Rayon による並列リポジトリ探査
    let mut repos: Vec<LocalRepo> = repo_dirs
        .into_par_iter()
        .filter_map(|dir| inspect_git_repository(&dir))
        .collect();

    // アクセス不能（非接続）なスキャンルートに含まれる既存キャッシュを保持
    for cached in existing_cache {
        let cached_path_norm = cached.path.to_lowercase().replace('/', "\\");
        let is_from_inaccessible = inaccessible_roots.iter().any(|root_str| {
            let root_norm = root_str.to_lowercase().replace('/', "\\");
            cached_path_norm.starts_with(&root_norm)
        });

        if is_from_inaccessible {
            if !repos.iter().any(|r| r.path.eq_ignore_ascii_case(&cached.path)) {
                let mut preserved = cached.clone();
                if !Path::new(&preserved.path).exists() {
                    preserved.git_status_summary = "Offline".to_string();
                }
                repos.push(preserved);
            }
        }
    }

    repos.dedup_by(|a, b| a.path.eq_ignore_ascii_case(&b.path));
    repos
}

/// 単一のGitリポジトリディレクトリ情報を `git` コマンド経由で詳細取得
pub fn inspect_git_repository(repo_path: &Path) -> Option<LocalRepo> {
    let repo_name = repo_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Unknown".to_string());

    let path_str = repo_path.to_string_lossy().to_string();

    // Remote URL の取得
    let remote_url = get_git_remote_url(repo_path);

    // HEAD SHA の取得
    let head_sha = get_git_output(repo_path, &["rev-parse", "HEAD"]);

    // カレントブランチの取得
    let current_branch = get_git_output(repo_path, &["branch", "--show-current"])
        .or_else(|| get_git_output(repo_path, &["rev-parse", "--abbrev-ref", "HEAD"]));

    // git status --porcelain の取得
    let status_raw = get_git_output(repo_path, &["status", "--porcelain"]).unwrap_or_default();

    let (git_status_summary, has_untracked, is_dirty) = parse_git_status(&status_raw);
    let last_modified = get_repo_last_modified(repo_path, &status_raw);

    Some(LocalRepo {
        name: repo_name,
        path: path_str,
        remote_url,
        head_sha,
        current_branch,
        git_status_summary,
        has_untracked,
        is_dirty,
        last_modified,
    })
}

/// リポジトリの変更ファイルまたは .git の最終更新日時を取得
fn get_repo_last_modified(repo_path: &Path, status_raw: &str) -> Option<String> {
    use chrono::{DateTime, Local};
    use std::fs;
    use std::time::SystemTime;

    let mut max_mtime: Option<SystemTime> = None;

    if !status_raw.trim().is_empty() {
        for line in status_raw.lines() {
            if line.len() < 3 {
                continue;
            }
            let rel_path_part = line[3..].trim();
            let actual_path = if let Some(pos) = rel_path_part.rfind("-> ") {
                &rel_path_part[pos + 3..]
            } else {
                rel_path_part
            };
            let clean_path = actual_path.trim_matches('"');
            let full_path = repo_path.join(clean_path);

            if let Ok(meta) = fs::metadata(&full_path) {
                if let Ok(mtime) = meta.modified() {
                    max_mtime = Some(max_mtime.map_or(mtime, |prev| prev.max(mtime)));
                }
            }
        }
    }

    if max_mtime.is_none() {
        let git_index = repo_path.join(".git").join("index");
        if let Ok(meta) = fs::metadata(&git_index) {
            if let Ok(mtime) = meta.modified() {
                max_mtime = Some(mtime);
            }
        }
    }

    if max_mtime.is_none() {
        if let Ok(meta) = fs::metadata(repo_path) {
            if let Ok(mtime) = meta.modified() {
                max_mtime = Some(mtime);
            }
        }
    }

    max_mtime.map(|mtime| {
        let dt: DateTime<Local> = mtime.into();
        dt.to_rfc3339()
    })
}

/// `git` コマンドの出力テキストを取得
fn get_git_output(repo_path: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = create_silent_command("git");
    cmd.current_dir(repo_path);
    cmd.args(args);

    match cmd.output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }
        _ => None,
    }
}

/// Remote URL の取得 (`origin` 優先、無ければ最初のRemote)
fn get_git_remote_url(repo_path: &Path) -> Option<String> {
    if let Some(url) = get_git_output(repo_path, &["remote", "get-url", "origin"]) {
        return Some(url);
    }
    // origin 以外のリモート一覧を取得
    if let Some(remotes) = get_git_output(repo_path, &["remote"]) {
        if let Some(first_remote) = remotes.lines().next() {
            return get_git_output(repo_path, &["remote", "get-url", first_remote.trim()]);
        }
    }
    None
}

/// `git status --porcelain` の解析
fn parse_git_status(status_output: &str) -> (String, bool, bool) {
    if status_output.trim().is_empty() {
        return ("Clean".to_string(), false, false);
    }

    let mut has_untracked = false;
    let mut has_modified = false;

    for line in status_output.lines() {
        if line.starts_with("??") {
            has_untracked = true;
        } else if !line.trim().is_empty() {
            has_modified = true;
        }
    }

    let summary = match (has_modified, has_untracked) {
        (true, true) => "Modified & Untracked",
        (true, false) => "Modified",
        (false, true) => "Untracked",
        (false, false) => "Clean",
    };

    (summary.to_string(), has_untracked, has_modified || has_untracked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scan_local_repositories_with_cache_preserves_offline_cache() {
        let roots = vec!["Z:\\InaccessibleDrive\\Repos".to_string()];
        let existing_cache = vec![LocalRepo {
            name: "offline-repo".to_string(),
            path: "Z:\\InaccessibleDrive\\Repos\\offline-repo".to_string(),
            remote_url: None,
            head_sha: Some("abc1234".to_string()),
            current_branch: Some("main".to_string()),
            git_status_summary: "Clean".to_string(),
            has_untracked: false,
            is_dirty: false,
            last_modified: None,
        }];

        let result = scan_local_repositories_with_cache(&roots, &existing_cache);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "offline-repo");
        assert_eq!(result[0].git_status_summary, "Offline");
    }
}
