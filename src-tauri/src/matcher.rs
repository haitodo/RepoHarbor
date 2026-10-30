use crate::models::{
    BackupStateEntry, BackupStateMap, GitHubRepo, LocalRepo, MatchedRepo, RepoSyncStatus,
    SourceType,
};
use chrono::TimeZone;
use std::collections::HashMap;

/// 大文字小文字無視の高速ルックアップ用インデックス ($O(1)$ ハッシュ検索)
pub struct BackupStateIndex<'a> {
    by_lower_key: HashMap<String, &'a BackupStateEntry>,
}

impl<'a> BackupStateIndex<'a> {
    pub fn new(backup_state: &'a BackupStateMap) -> Self {
        let mut by_lower_key = HashMap::with_capacity(backup_state.len() * 2);
        for (k, entry) in backup_state {
            by_lower_key.insert(k.to_lowercase(), entry);
        }
        Self { by_lower_key }
    }

    #[inline]
    pub fn find(&self, name: &str, owner: Option<&str>) -> Option<&'a BackupStateEntry> {
        let name_lower = name.to_lowercase();
        if let Some(owner_str) = owner {
            let full_key = format!("{}/{}", owner_str.to_lowercase(), name_lower);
            if let Some(entry) = self.by_lower_key.get(&full_key) {
                return Some(*entry);
            }
        }
        self.by_lower_key.get(&name_lower).copied()
    }
}

/// `BackupStateMap` からリポジトリ情報を柔軟に検索 (owner/name 優先、大文字小文字無視、単体互換用)
#[allow(dead_code)]
fn find_backup_entry<'a>(
    backup_state: &'a BackupStateMap,
    name: &str,
    owner: Option<&str>,
) -> Option<&'a BackupStateEntry> {
    // 1. owner/name で完全一致
    if let Some(owner_str) = owner {
        let full_key = format!("{}/{}", owner_str, name);
        if let Some(entry) = backup_state.get(&full_key) {
            return Some(entry);
        }
    }

    // 2. name で完全一致
    if let Some(entry) = backup_state.get(name) {
        return Some(entry);
    }

    // 3. 大文字小文字無視インデックスによる O(1) 解決
    BackupStateIndex::new(backup_state).find(name, owner)
}

/// 日時文字列を Unix timestamp (秒) に柔軟に変換
fn parse_date_to_timestamp(date_str: &str) -> Option<i64> {
    let s = date_str.trim();
    if s.is_empty() {
        return None;
    }

    // 1. RFC3339 / ISO8601 (タイムゾーンオフセット指定あり)
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }

    // 2. タイムゾーンなし表記 (ローカル時刻としてパース)
    let naive_formats = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
    ];

    for fmt in naive_formats {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            if let Some(dt) = chrono::Local.from_local_datetime(&naive).single() {
                return Some(dt.timestamp());
            }
            return Some(naive.and_utc().timestamp());
        }
    }

    None
}

struct BackupDirCache {
    dest_path: Option<std::path::PathBuf>,
    repositories_entries: std::collections::HashSet<String>,
    gitmirror_entries: std::collections::HashSet<String>,
}

impl BackupDirCache {
    fn new(backup_dest: Option<&str>) -> Self {
        let dest_str = match backup_dest {
            Some(s) if !s.trim().is_empty() => s.trim(),
            _ => {
                return Self {
                    dest_path: None,
                    repositories_entries: std::collections::HashSet::new(),
                    gitmirror_entries: std::collections::HashSet::new(),
                }
            }
        };

        let dest = std::path::Path::new(dest_str);
        if !dest.exists() {
            return Self {
                dest_path: None,
                repositories_entries: std::collections::HashSet::new(),
                gitmirror_entries: std::collections::HashSet::new(),
            };
        }

        let mut repositories_entries = std::collections::HashSet::new();
        if let Ok(rd) = std::fs::read_dir(dest.join("Repositories")) {
            for entry in rd.flatten() {
                repositories_entries.insert(entry.file_name().to_string_lossy().to_lowercase());
            }
        }

        let mut gitmirror_entries = std::collections::HashSet::new();
        if let Ok(rd) = std::fs::read_dir(dest.join("GitMirror")) {
            for entry in rd.flatten() {
                gitmirror_entries.insert(entry.file_name().to_string_lossy().to_lowercase());
            }
        }

        Self {
            dest_path: Some(dest.to_path_buf()),
            repositories_entries,
            gitmirror_entries,
        }
    }

    fn resolve_path(&self, name: &str, entry: Option<&BackupStateEntry>) -> Option<String> {
        let dest = self.dest_path.as_ref()?;
        let name_lower = name.to_lowercase();

        // 1. entry の repo_dir または bundle を確認
        if let Some(e) = entry {
            if let Some(ref r_dir) = e.repo_dir {
                let p = dest.join(r_dir);
                if p.exists() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
            if let Some(ref b_file) = e.bundle {
                let p = dest.join(b_file);
                if p.exists() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
        }

        // 2. キャッシュされた Repositories フォルダ確認 (メモリO(1))
        if self.repositories_entries.contains(&name_lower) {
            let p = dest.join("Repositories").join(name);
            return Some(p.to_string_lossy().to_string());
        }

        // 3. キャッシュされた GitMirror フォルダ確認 (メモリO(1))
        let bundle_name = format!("{}.bundle", name_lower);
        if self.gitmirror_entries.contains(&bundle_name) {
            let p = dest.join("GitMirror").join(format!("{}.bundle", name));
            return Some(p.to_string_lossy().to_string());
        }

        let git_dir_name = format!("{}.git", name_lower);
        if self.gitmirror_entries.contains(&git_dir_name) {
            let p = dest.join("GitMirror").join(format!("{}.git", name));
            return Some(p.to_string_lossy().to_string());
        }

        None
    }
}

/// バックアップ先の実在パスを解決 (単体呼び出し用互換関数)
#[allow(dead_code)]
fn resolve_backup_path(
    backup_dest: Option<&str>,
    name: &str,
    entry: Option<&BackupStateEntry>,
) -> Option<String> {
    let cache = BackupDirCache::new(backup_dest);
    cache.resolve_path(name, entry)
}

/// リポジトリの照合とステータス判定
pub fn match_repositories(
    github_repos: &[GitHubRepo],
    local_repos: &[LocalRepo],
    backup_state: &BackupStateMap,
    backup_dest: Option<&str>,
) -> Vec<MatchedRepo> {
    let mut matched_map: HashMap<String, MatchedRepo> = HashMap::with_capacity(github_repos.len() + local_repos.len());
    let mut name_to_key: HashMap<String, String> = HashMap::with_capacity(github_repos.len());
    let dir_cache = BackupDirCache::new(backup_dest);
    let backup_index = BackupStateIndex::new(backup_state);

    // 1. GitHub リポジトリの登録
    for gh in github_repos {
        let key = format!("{}/{}", gh.owner.to_lowercase(), gh.name.to_lowercase());
        let backup_entry = backup_index.find(&gh.name, Some(&gh.owner));
        let last_backup = backup_entry.and_then(|s| s.last_backup.clone());
        let needs_backup = check_github_needs_backup(last_backup.as_deref(), &gh.updated_at);
        let status = if needs_backup {
            RepoSyncStatus::BackupNeeded
        } else {
            RepoSyncStatus::RemoteOnly
        };
        let backup_path = dir_cache.resolve_path(&gh.name, backup_entry);

        name_to_key.insert(gh.name.to_lowercase(), key.clone());

        matched_map.insert(
            key.clone(),
            MatchedRepo {
                id: key.clone(),
                name: gh.name.clone(),
                owner: Some(gh.owner.clone()),
                local_path: None,
                remote_url: Some(gh.clone_url.clone()),
                status,
                source: SourceType::GitHub,
                head_sha: None,
                last_backup,
                is_private: gh.is_private,
                is_archived: gh.is_archived,
                is_fork: gh.is_fork,
                needs_backup,
                local_git_status: None,
                backup_path,
            },
        );
    }

    // 2. ローカルリポジトリとの照合
    for local in local_repos {
        let normalized_remote = local
            .remote_url
            .as_ref()
            .and_then(|url| parse_owner_repo_from_url(url));

        let mut matched_key = None;

        if let Some(ref owner_repo) = normalized_remote {
            let key = owner_repo.to_lowercase();
            if matched_map.contains_key(&key) {
                matched_key = Some(key);
            }
        }

        // リモートURLで一致しない場合は名前だけで一致判定を試行 ($O(1) ルックアップ)
        if matched_key.is_none() {
            if let Some(key) = name_to_key.get(&local.name.to_lowercase()) {
                matched_key = Some(key.clone());
            }
        }

        let owner = normalized_remote
            .as_ref()
            .and_then(|owner_repo| owner_repo.split('/').next().map(|s| s.to_string()));

        let backup_entry = backup_index.find(&local.name, owner.as_deref());
        let last_backup = backup_entry.and_then(|s| s.last_backup.clone());
        let last_sha = backup_entry.and_then(|s| s.head.clone());
        let backup_path = dir_cache.resolve_path(&local.name, backup_entry);

        if let Some(key) = matched_key {
            // 両方に存在
            let entry = matched_map.get_mut(&key).unwrap();
            entry.local_path = Some(local.path.clone());
            if entry.remote_url.is_none() {
                entry.remote_url = local.remote_url.clone();
            }
            entry.source = SourceType::Both;
            entry.head_sha = local.head_sha.clone();
            entry.last_backup = last_backup;
            entry.backup_path = backup_path;

            // ステータス判定
            let needs_backup = check_local_needs_backup(
                entry.last_backup.as_deref(),
                last_sha.as_deref(),
                local.head_sha.as_deref(),
                local.is_dirty,
                local.last_modified.as_deref(),
            );

            entry.needs_backup = needs_backup;
            entry.local_git_status = Some(local.git_status_summary.clone());
            entry.status = if needs_backup {
                RepoSyncStatus::BackupNeeded
            } else {
                RepoSyncStatus::UpToDate
            };
        } else {
            // ローカルのみ存在
            let key = format!("local/{}", local.name.to_lowercase());
            let needs_backup = check_local_needs_backup(
                last_backup.as_deref(),
                last_sha.as_deref(),
                local.head_sha.as_deref(),
                local.is_dirty,
                local.last_modified.as_deref(),
            );

            let status = if needs_backup {
                RepoSyncStatus::BackupNeeded
            } else {
                RepoSyncStatus::LocalOnly
            };

            matched_map.insert(
                key.clone(),
                MatchedRepo {
                    id: key,
                    name: local.name.clone(),
                    owner,
                    local_path: Some(local.path.clone()),
                    remote_url: local.remote_url.clone(),
                    status,
                    source: SourceType::Local,
                    head_sha: local.head_sha.clone(),
                    last_backup,
                    is_private: false,
                    is_archived: false,
                    is_fork: false,
                    needs_backup,
                    local_git_status: Some(local.git_status_summary.clone()),
                    backup_path,
                },
            );
        }
    }

    let mut result: Vec<MatchedRepo> = matched_map.into_values().collect();
    result.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

/// Git Remote URL から `owner/repo` 文字列を抽出
pub fn parse_owner_repo_from_url(url: &str) -> Option<String> {
    let clean_url = url.trim().trim_end_matches(".git");

    if let Some(pos) = clean_url.rfind(':') {
        // git@github.com:owner/repo
        let after_colon = &clean_url[pos + 1..];
        if after_colon.contains('/') {
            return Some(after_colon.to_string());
        }
    }

    if let Some(pos) = clean_url.find("github.com/") {
        // https://github.com/owner/repo
        let after = &clean_url[pos + "github.com/".len()..];
        let parts: Vec<&str> = after.split('/').collect();
        if parts.len() >= 2 {
            return Some(format!("{}/{}", parts[0], parts[1]));
        }
    }

    None
}

/// ローカルリポジトリのバックアップ必要性を判定
pub fn check_local_needs_backup(
    last_backup: Option<&str>,
    last_sha: Option<&str>,
    local_head_sha: Option<&str>,
    is_dirty: bool,
    last_modified: Option<&str>,
) -> bool {
    let last_backup_str = match last_backup {
        Some(s) => s,
        None => return true, // バックアップ履歴がない場合は要バックアップ
    };

    // コミットSHAの比較 (新しいコミットがある場合)
    if let (Some(l_sha), Some(h_sha)) = (last_sha, local_head_sha) {
        if l_sha != h_sha {
            return true;
        }
    } else if last_sha.is_none() && local_head_sha.is_some() {
        return true;
    }

    // 未コミット・未追跡変更がある場合
    if is_dirty {
        if let Some(mod_str) = last_modified {
            let mod_time = parse_date_to_timestamp(mod_str);
            let backup_time = parse_date_to_timestamp(last_backup_str);

            if let (Some(m_ts), Some(b_ts)) = (mod_time, backup_time) {
                // ローカルファイルの最終更新日時がバックアップ日時より5秒以上新しい場合のみ要バックアップ
                return m_ts > b_ts + 5;
            }
        }
        // last_modified のパース失敗時、前回バックアップが存在すれば不要とする
        return false;
    }

    false
}

/// GitHub リポジトリのバックアップ必要性を判定
fn check_github_needs_backup(last_backup: Option<&str>, updated_at: &str) -> bool {
    let last_backup_str = match last_backup {
        Some(s) => s,
        None => return true, // バックアップ履歴がない場合は要バックアップ
    };

    if updated_at.trim().is_empty() {
        return false; // updated_at 情報がない場合はバックアップが存在すれば不要とみなす
    }

    let updated_time = parse_date_to_timestamp(updated_at);
    let backup_time = parse_date_to_timestamp(last_backup_str);

    if let (Some(u_ts), Some(b_ts)) = (updated_time, backup_time) {
        // GitHub側の最終更新日時がバックアップ日時より60秒以上新しい場合のみ要バックアップ (時刻ズレ許容)
        u_ts > b_ts + 60
    } else {
        // 日時パース失敗時は、バックアップが存在すれば不要とする
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::BackupStateEntry;

    #[test]
    fn test_github_needs_backup_logic() {
        // バックアップなし
        assert!(check_github_needs_backup(None, "2026-08-05T12:00:00Z"));

        // バックアップが最新
        assert!(!check_github_needs_backup(
            Some("2026-08-05T13:00:00+09:00"),
            "2026-08-05T03:00:00Z" // 03:00 UTC = 12:00 JST (バックアップより前)
        ));

        // GitHub側が更新されている
        assert!(check_github_needs_backup(
            Some("2026-08-05T10:00:00+09:00"),
            "2026-08-05T12:00:00Z" // 12:00 UTC = 21:00 JST (バックアップより後)
        ));
    }
    #[test]
    fn test_github_needs_backup_naive_datetime() {
        // タイムゾーンなしのローカル表記 (22:42:27 JST = 13:42:27 UTC)
        // updated_at が 13:30:00 UTC (= 22:30:00 JST, バックアップより前)
        assert!(!check_github_needs_backup(
            Some("2026-08-05T22:42:27"),
            "2026-08-05T13:30:00Z"
        ));
    }

    #[test]
    fn test_find_backup_entry_case_insensitive() {
        let mut backup_state = BackupStateMap::new();
        backup_state.insert(
            "llmspace".to_string(),
            BackupStateEntry {
                head: None,
                last_backup: Some("2026-08-05T22:42:27".to_string()),
                source: "GitHub".to_string(),
                bundle: Some("GitMirror/llmspace.git".to_string()),
                repo_dir: None,
            },
        );

        let gh_repo = GitHubRepo {
            name: "LLMSpace".to_string(),
            owner: "test-owner".to_string(),
            clone_url: "https://github.com/test-owner/LLMSpace.git".to_string(),
            ssh_url: "git@github.com:test-owner/LLMSpace.git".to_string(),
            default_branch: "main".to_string(),
            is_private: false,
            is_archived: false,
            is_fork: false,
            updated_at: "2026-08-05T13:30:00Z".to_string(),
            visibility: "public".to_string(),
        };

        let matched = match_repositories(&[gh_repo], &[], &backup_state, None);
        assert_eq!(matched.len(), 1);
        assert!(!matched[0].needs_backup);
        assert_eq!(matched[0].status, RepoSyncStatus::RemoteOnly);
    }

    #[test]
    fn test_check_local_needs_backup_untracked_already_backed_up() {
        // 未追跡ファイルがあるが、バックアップ日時より前の場合 -> バックアップ不要
        let last_backup = Some("2026-08-05T23:30:00+09:00");
        let head_sha = Some("abc1234");
        let last_modified = Some("2026-08-05T23:20:00+09:00");

        assert!(!check_local_needs_backup(
            last_backup,
            head_sha,
            head_sha,
            true, // is_dirty
            last_modified
        ));
    }

    #[test]
    fn test_check_local_needs_backup_untracked_modified_after_backup() {
        // バックアップ後に新しい未追跡ファイルが作成された場合 -> バックアップ必要
        let last_backup = Some("2026-08-05T23:30:00+09:00");
        let head_sha = Some("abc1234");
        let last_modified = Some("2026-08-05T23:40:00+09:00");

        assert!(check_local_needs_backup(
            last_backup,
            head_sha,
            head_sha,
            true, // is_dirty
            last_modified
        ));
    }
}
