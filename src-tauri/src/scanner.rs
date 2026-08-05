use crate::models::LocalRepo;
use std::path::Path;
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
    let mut repos = Vec::new();

    for root_str in roots {
        let root = Path::new(root_str);
        if !root.exists() || !root.is_dir() {
            continue;
        }

        // WalkDir を使用して .git ディレクトリを探索 (最大深度8レベル程度に制限)
        let walker = WalkDir::new(root)
            .max_depth(8)
            .into_iter()
            .filter_entry(|e| {
                // .git の中身は再帰走査しない
                if e.file_name() == ".git" && e.depth() > 0 {
                    return true;
                }
                // node_modules や target などの巨大フォルダは走査スキップ
                let name = e.file_name().to_string_lossy();
                name != "node_modules" && name != "target" && name != ".venv" && name != "vendor"
            });

        for entry in walker.filter_map(|e| e.ok()) {
            if entry.file_type().is_dir() && entry.file_name() == ".git" {
                if let Some(parent) = entry.path().parent() {
                    if let Some(repo_info) = inspect_git_repository(parent) {
                        repos.push(repo_info);
                    }
                }
            }
        }
    }

    // 重複パスの排除
    repos.dedup_by(|a, b| a.path == b.path);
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

    Some(LocalRepo {
        name: repo_name,
        path: path_str,
        remote_url,
        head_sha,
        current_branch,
        git_status_summary,
        has_untracked,
        is_dirty,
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
