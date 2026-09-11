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
                // 依存関係やビルド生成物、システム・エディタフォルダは走査スキップ
                !(lower == "node_modules"
                    || lower == "target"
                    || lower == ".venv"
                    || lower == "venv"
                    || lower == "vendor"
                    || lower == ".cargo"
                    || lower == ".rustup"
                    || lower == "$recycle.bin"
                    || lower == "system volume information"
                    || lower == ".idea"
                    || lower == ".vscode"
                    || lower == "dist"
                    || lower == "build"
                    || lower == "out"
                    || lower == ".next"
                    || lower == ".nuxt"
                    || lower == "bin"
                    || lower == "obj"
                    || lower == "tmp"
                    || lower == "temp")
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

/// 単一のGitリポジトリディレクトリ情報を高速取得
pub fn inspect_git_repository(repo_path: &Path) -> Option<LocalRepo> {
    let repo_name = repo_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Unknown".to_string());

    let path_str = repo_path.to_string_lossy().to_string();

    // 1. Remote URL の高速取得 (.git/config を直接読み込み、失敗時は git remote get-url)
    let remote_url = get_remote_url_fast(repo_path);

    // 2. ブランチ名と HEAD SHA の高速取得 (.git/HEAD および refs を直接解析)
    let (mut current_branch, mut head_sha) = get_branch_and_sha_fast(repo_path);

    // 3. git status --porcelain=v1 -b を1回のプロセス起動で取得
    let status_raw = get_git_output(repo_path, &["status", "--porcelain=v1", "-b"]).unwrap_or_default();

    // -b フラグによるブランチ情報のフォールバック抽出 (例: ## main...origin/main)
    if current_branch.is_none() {
        if let Some(first_line) = status_raw.lines().next() {
            if let Some(branch_part) = first_line.strip_prefix("## ") {
                let b = branch_part.split("...").next().unwrap_or("").trim();
                let b = b.split(' ').next().unwrap_or("").trim();
                if !b.is_empty() && b != "HEAD (no branch)" && b != "Initial commit on" {
                    current_branch = Some(b.to_string());
                }
            }
        }
    }

    // HEAD SHA が未取得の場合のみフォールバック
    if head_sha.is_none() {
        head_sha = get_git_output(repo_path, &["rev-parse", "HEAD"]);
    }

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

/// .git/config から直接 Remote URL を取得 (高速: 0 プロセス)
fn get_remote_url_fast(repo_path: &Path) -> Option<String> {
    let config_path = repo_path.join(".git").join("config");
    if let Ok(content) = std::fs::read_to_string(&config_path) {
        let mut in_origin_section = false;
        let mut first_url = None;
        let mut origin_url = None;

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                let section = trimmed[1..trimmed.len() - 1].trim();
                in_origin_section = section.eq_ignore_ascii_case("remote \"origin\"");
            } else if let Some((key, val)) = trimmed.split_once('=') {
                let key = key.trim();
                if key.eq_ignore_ascii_case("url") {
                    let url = val.trim().to_string();
                    if in_origin_section {
                        origin_url = Some(url);
                        break;
                    } else if first_url.is_none() {
                        first_url = Some(url);
                    }
                }
            }
        }

        if let Some(u) = origin_url.or(first_url) {
            return Some(u);
        }
    }

    get_git_remote_url(repo_path)
}

/// .git/HEAD および refs から直接ブランチ名と HEAD SHA を取得 (高速: 0 プロセス)
fn get_branch_and_sha_fast(repo_path: &Path) -> (Option<String>, Option<String>) {
    let git_dir = repo_path.join(".git");
    let head_path = git_dir.join("HEAD");
    let mut current_branch = None;
    let mut head_sha = None;

    if let Ok(head_content) = std::fs::read_to_string(&head_path) {
        let head_trimmed = head_content.trim();
        if let Some(ref_path) = head_trimmed.strip_prefix("ref:") {
            let ref_trimmed = ref_path.trim();
            if let Some(branch) = ref_trimmed.strip_prefix("refs/heads/") {
                current_branch = Some(branch.to_string());
            } else {
                current_branch = Some(ref_trimmed.to_string());
            }

            // 1. ルーズrefからSHAを取得
            let direct_ref = git_dir.join(ref_trimmed);
            if let Ok(sha_content) = std::fs::read_to_string(&direct_ref) {
                let s = sha_content.trim();
                if s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()) {
                    head_sha = Some(s.to_string());
                }
            }

            // 2. packed-refs からSHAを取得 (ルーズrefにない場合)
            if head_sha.is_none() {
                let packed_path = git_dir.join("packed-refs");
                if let Ok(packed_content) = std::fs::read_to_string(&packed_path) {
                    for line in packed_content.lines() {
                        let trimmed = line.trim();
                        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('^') {
                            continue;
                        }
                        if let Some((sha, name)) = trimmed.split_once(' ') {
                            if name.trim() == ref_trimmed && sha.trim().len() == 40 && sha.trim().chars().all(|c| c.is_ascii_hexdigit()) {
                                head_sha = Some(sha.trim().to_string());
                                break;
                            }
                        }
                    }
                }
            }
        } else if head_trimmed.len() == 40 && head_trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            // デタッチドHEAD (HEADに直接40桁SHAが記載)
            head_sha = Some(head_trimmed.to_string());
        }
    }

    (current_branch, head_sha)
}

/// リポジトリの変更ファイルまたは .git の最終更新日時を取得
fn get_repo_last_modified(repo_path: &Path, status_raw: &str) -> Option<String> {
    use chrono::{DateTime, Local};
    use std::fs;
    use std::time::SystemTime;

    let mut max_mtime: Option<SystemTime> = None;

    if !status_raw.trim().is_empty() {
        for line in status_raw.lines() {
            if line.len() < 3 || line.starts_with("##") {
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
        if line.starts_with("##") {
            continue;
        }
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

    #[test]
    fn test_parse_git_status_with_branch_line() {
        // ブランチヘッダー付きの Clean
        let clean_output = "## main...origin/main\n";
        let (summary, has_untracked, is_dirty) = parse_git_status(clean_output);
        assert_eq!(summary, "Clean");
        assert!(!has_untracked);
        assert!(!is_dirty);

        // ブランチヘッダー付きの Modified & Untracked
        let dirty_output = "## feature/test\n M src/main.rs\n?? new_file.txt\n";
        let (summary, has_untracked, is_dirty) = parse_git_status(dirty_output);
        assert_eq!(summary, "Modified & Untracked");
        assert!(has_untracked);
        assert!(is_dirty);
    }

    #[test]
    fn test_fast_git_metadata_parsers() {
        let temp_dir = std::env::temp_dir().join(format!("repoharbor_git_test_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let git_dir = temp_dir.join(".git");
        let refs_dir = git_dir.join("refs").join("heads");
        std::fs::create_dir_all(&refs_dir).unwrap();

        // 1. .git/config の作成
        let config_content = "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = https://github.com/example/fast-repo.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n";
        std::fs::write(git_dir.join("config"), config_content).unwrap();

        // 2. .git/HEAD の作成
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/develop\n").unwrap();

        // 3. .git/refs/heads/develop の作成
        let fake_sha = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
        std::fs::write(refs_dir.join("develop"), format!("{}\n", fake_sha)).unwrap();

        // 高速パーサーの検証
        let remote_url = get_remote_url_fast(&temp_dir);
        assert_eq!(remote_url, Some("https://github.com/example/fast-repo.git".to_string()));

        let (branch, sha) = get_branch_and_sha_fast(&temp_dir);
        assert_eq!(branch, Some("develop".to_string()));
        assert_eq!(sha, Some(fake_sha.to_string()));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
