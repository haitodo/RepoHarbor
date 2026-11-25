use crate::models::LocalRepo;
use rayon::prelude::*;
use sha2::{Digest, Sha256};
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
    let mut inaccessible_roots: Vec<PathBuf> = Vec::new();

    for root_str in roots {
        let root = Path::new(root_str);
        if root_str.trim().is_empty() {
            continue;
        }
        if !root.is_dir() {
            inaccessible_roots.push(cache_path(root_str));
            continue;
        }

        // WalkDir を使用してリポジトリ探索 (.git 内部や巨大キャッシュフォルダはスキップ)
        let walker = WalkDir::new(root)
            .max_depth(8)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 || !e.file_type().is_dir() {
                    return true;
                }
                const SKIP_DIRS: &[&str] = &[
                    "node_modules",
                    "target",
                    ".venv",
                    "venv",
                    "vendor",
                    ".cargo",
                    ".rustup",
                    "$recycle.bin",
                    "system volume information",
                    ".idea",
                    ".vscode",
                    "dist",
                    "build",
                    "out",
                    ".next",
                    ".nuxt",
                    "bin",
                    "obj",
                    "tmp",
                    "temp",
                ];
                if let Some(s) = e.file_name().to_str() {
                    // .git フォルダの内部は再帰走査しない (ゼロアロケーション判定)
                    if s.eq_ignore_ascii_case(".git") {
                        return false;
                    }
                    // 依存関係やビルド生成物、システム・エディタフォルダは走査スキップ
                    !SKIP_DIRS.iter().any(|&skip| s.eq_ignore_ascii_case(skip))
                } else {
                    let name = e.file_name().to_string_lossy();
                    if name.eq_ignore_ascii_case(".git") {
                        return false;
                    }
                    !SKIP_DIRS
                        .iter()
                        .any(|&skip| name.eq_ignore_ascii_case(skip))
                }
            });

        let mut it = walker;
        while let Some(entry_res) = it.next() {
            if let Ok(entry) = entry_res {
                if entry.file_type().is_dir() {
                    // ディレクトリ直下に .git が存在するか確認
                    if entry.path().join(".git").exists() {
                        repo_dirs.push(entry.path().to_path_buf());
                        // リポジトリ直下のサブディレクトリは再帰走査不要なのでスキップ
                        it.skip_current_dir();
                    }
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
    let mut seen: std::collections::HashSet<_> =
        repos.iter().map(|r| cache_path(&r.path)).collect();
    for cached in existing_cache {
        let cached_path = cache_path(&cached.path);
        if inaccessible_roots
            .iter()
            .any(|root| cached_path.starts_with(root))
            && seen.insert(cached_path)
        {
            let mut preserved = cached.clone();
            if !Path::new(&preserved.path).exists() {
                preserved.git_status_summary = "Offline".to_string();
            }
            repos.push(preserved);
        }
    }

    repos
}

fn cache_path(path: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.replace('/', "\\").to_lowercase())
    } else {
        PathBuf::from(path)
    }
}

pub(crate) fn git_path(bytes: &[u8]) -> Option<&Path> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(Path::new(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(bytes).ok().map(Path::new)
    }
}

/// 単一のGitリポジトリディレクトリ情報を高速取得
pub fn inspect_git_repository(repo_path: &Path) -> Option<LocalRepo> {
    let repo_name = repo_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Unknown".to_string());

    let path_str = repo_path.to_string_lossy().to_string();

    let remote_url = get_remote_url(repo_path);

    // NUL 区切りで取得すると、日本語や改行を含むパスも引用・エスケープされない。
    let status = create_silent_command("git")
        .current_dir(repo_path)
        .args([
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-renames",
            "-z",
            "--untracked-files=all",
        ])
        .output()
        .ok()?;
    if !status.status.success() {
        return None;
    }
    let mut head_sha = None;
    let mut current_branch = None;
    let mut modified = false;
    let mut has_untracked = false;
    let mut worktree = Sha256::new();
    let mut last_mtime = None;
    for raw in status.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let record = String::from_utf8_lossy(raw);
        if let Some(oid) = record.strip_prefix("# branch.oid ") {
            head_sha = (oid != "(initial)").then(|| oid.to_owned());
        } else if let Some(branch) = record.strip_prefix("# branch.head ") {
            current_branch = (branch != "(detached)").then(|| branch.to_owned());
        } else if !record.starts_with('#') {
            let raw_path = if raw.starts_with(b"? ") {
                has_untracked = true;
                &raw[2..]
            } else {
                modified = true;
                // Ordinary entries have eight fields before the path, unmerged entries ten.
                let fields = if record.starts_with("u ") { 11 } else { 9 };
                raw.splitn(fields, |&b| b == b' ').last()?
            };
            let path = git_path(raw_path)?;
            worktree.update(raw);
            worktree.update([0]);
            if let Ok(meta) = repo_path.join(path).metadata() {
                worktree.update(meta.len().to_le_bytes());
                let mtime = filetime::FileTime::from_last_modification_time(&meta);
                worktree.update(mtime.unix_seconds().to_le_bytes());
                worktree.update(mtime.nanoseconds().to_le_bytes());
                if let Ok(time) = meta.modified() {
                    last_mtime =
                        Some(last_mtime.map_or(time, |prev: std::time::SystemTime| prev.max(time)));
                }
            }
        }
    }
    let refs = create_silent_command("git")
        .current_dir(repo_path)
        .args([
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname) %(objectname)",
        ])
        .output()
        .ok()?;
    if !refs.status.success() {
        return None;
    }
    let mut refs_hash = Sha256::new();
    refs_hash.update(&refs.stdout);
    if let Some(head) = &head_sha {
        refs_hash.update(head);
    }
    if let Some(branch) = &current_branch {
        refs_hash.update(branch);
    }
    let refs_version = Some(if refs.stdout.is_empty() && head_sha.is_none() {
        "empty".to_owned()
    } else {
        format!("{:x}", refs_hash.finalize())
    });
    let worktree_version = Some(format!("{:x}", worktree.finalize()));
    let last_modified = last_mtime.map(|t| chrono::DateTime::<chrono::Local>::from(t).to_rfc3339());
    let git_status_summary = match (modified, has_untracked) {
        (true, true) => "Modified & Untracked",
        (true, false) => "Modified",
        (false, true) => "Untracked",
        (false, false) => "Clean",
    }
    .to_owned();
    let is_dirty = modified || has_untracked;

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
        worktree_version,
        refs_version,
    })
}

fn get_remote_url(repo_path: &Path) -> Option<String> {
    let output = create_silent_command("git")
        .current_dir(repo_path)
        .args(["remote", "-v"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_fetch_remote(&String::from_utf8_lossy(&output.stdout))
}

fn parse_fetch_remote(remotes: &str) -> Option<String> {
    let mut first = None;
    for line in remotes.lines() {
        if let Some((name, url)) = line
            .strip_suffix(" (fetch)")
            .and_then(|s| s.split_once('\t'))
        {
            if name == "origin" {
                return Some(url.to_owned());
            }
            first.get_or_insert(url);
        }
    }
    first.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scan_local_repositories_with_cache_preserves_offline_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("offline");
        let roots = vec![missing.to_string_lossy().into_owned()];
        let existing_cache = vec![LocalRepo {
            name: "offline-repo".to_string(),
            path: missing.join("repo").to_string_lossy().into_owned(),
            remote_url: None,
            head_sha: Some("abc1234".to_string()),
            current_branch: Some("main".to_string()),
            git_status_summary: "Clean".to_string(),
            has_untracked: false,
            is_dirty: false,
            last_modified: None,
            worktree_version: None,
            refs_version: None,
        }];

        let result = scan_local_repositories_with_cache(&roots, &existing_cache);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "offline-repo");
        assert_eq!(result[0].git_status_summary, "Offline");
    }

    #[test]
    fn chooses_origin_fetch_url() {
        let remotes = "fork\tfile:///repo (fetch)\norigin\tother (push)\norigin\thttps://github.com/a/b (fetch)";
        assert_eq!(
            parse_fetch_remote(remotes).as_deref(),
            Some("https://github.com/a/b")
        );
        assert!(parse_fetch_remote("").is_none());
    }
}
