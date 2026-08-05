use crate::models::{
    BackupStateMap, GitHubRepo, LocalRepo, MatchedRepo, RepoSyncStatus, SourceType,
};
use std::collections::HashMap;

/// リポジトリの照合とステータス判定
pub fn match_repositories(
    github_repos: &[GitHubRepo],
    local_repos: &[LocalRepo],
    backup_state: &BackupStateMap,
) -> Vec<MatchedRepo> {
    let mut matched_map: HashMap<String, MatchedRepo> = HashMap::new();

    // 1. GitHub リポジトリの登録
    for gh in github_repos {
        let key = format!("{}/{}", gh.owner.to_lowercase(), gh.name.to_lowercase());
        let last_backup = backup_state.get(&gh.name).and_then(|s| s.last_backup.clone());
        let needs_backup = check_github_needs_backup(last_backup.as_deref(), &gh.updated_at);
        let status = if needs_backup {
            RepoSyncStatus::BackupNeeded
        } else {
            RepoSyncStatus::RemoteOnly
        };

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

        // リモートURLで一致しない場合は名前だけで一致判定を試行
        if matched_key.is_none() {
            for (key, repo) in matched_map.iter() {
                if repo.name.eq_ignore_ascii_case(&local.name) {
                    matched_key = Some(key.clone());
                    break;
                }
            }
        }

        let last_backup = backup_state
            .get(&local.name)
            .and_then(|s| s.last_backup.clone());
        let last_sha = backup_state.get(&local.name).and_then(|s| s.head.clone());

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

            // ステータス判定
            let needs_backup = local.is_dirty
                || last_sha.as_deref() != local.head_sha.as_deref()
                || entry.last_backup.is_none();

            entry.needs_backup = needs_backup;
            entry.status = if local.is_dirty {
                if local.has_untracked {
                    RepoSyncStatus::Untracked
                } else {
                    RepoSyncStatus::Modified
                }
            } else if needs_backup {
                RepoSyncStatus::BackupNeeded
            } else {
                RepoSyncStatus::UpToDate
            };
        } else {
            // ローカルのみ存在
            let key = format!("local/{}", local.name.to_lowercase());
            let needs_backup = local.is_dirty
                || last_sha.as_deref() != local.head_sha.as_deref()
                || last_backup.is_none();

            let status = if local.is_dirty {
                if local.has_untracked {
                    RepoSyncStatus::Untracked
                } else {
                    RepoSyncStatus::Modified
                }
            } else if needs_backup {
                RepoSyncStatus::BackupNeeded
            } else {
                RepoSyncStatus::LocalOnly
            };

            matched_map.insert(
                key.clone(),
                MatchedRepo {
                    id: key,
                    name: local.name.clone(),
                    owner: None,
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

/// GitHub リポジトリのバックアップ必要性を判定
fn check_github_needs_backup(last_backup: Option<&str>, updated_at: &str) -> bool {
    let last_backup_str = match last_backup {
        Some(s) => s,
        None => return true, // バックアップ履歴がない場合は要バックアップ
    };

    if updated_at.trim().is_empty() {
        return false; // updated_at 情報がない場合はバックアップが存在すれば不要とみなす
    }

    // updated_at のパース (ISO 8601 / RFC 3339)
    let updated_time = chrono::DateTime::parse_from_rfc3339(updated_at)
        .map(|dt| dt.timestamp())
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(updated_at, "%Y-%m-%dT%H:%M:%S")
                .map(|dt| dt.and_utc().timestamp())
        });

    // last_backup のパース
    let backup_time = chrono::DateTime::parse_from_rfc3339(last_backup_str)
        .map(|dt| dt.timestamp())
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(last_backup_str, "%Y-%m-%dT%H:%M:%S")
                .map(|dt| dt.and_utc().timestamp())
        });

    if let (Ok(u_ts), Ok(b_ts)) = (updated_time, backup_time) {
        // GitHub側の最終更新日時がバックアップ日時より新しい場合のみ要バックアップ
        u_ts > b_ts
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
    fn test_match_repositories_remote_only_with_backup() {
        let gh_repo = GitHubRepo {
            name: "test-repo".to_string(),
            owner: "test-owner".to_string(),
            clone_url: "https://github.com/test-owner/test-repo.git".to_string(),
            ssh_url: "git@github.com:test-owner/test-repo.git".to_string(),
            default_branch: "main".to_string(),
            is_private: false,
            is_archived: false,
            is_fork: false,
            updated_at: "2026-08-05T00:00:00Z".to_string(),
            visibility: "public".to_string(),
        };

        let mut backup_state = BackupStateMap::new();
        backup_state.insert(
            "test-repo".to_string(),
            BackupStateEntry {
                head: None,
                last_backup: Some("2026-08-05T12:00:00+09:00".to_string()),
                source: "GitHub".to_string(),
                bundle: Some("GitMirror/test-repo.git".to_string()),
                repo_dir: None,
            },
        );

        let matched = match_repositories(&[gh_repo], &[], &backup_state);
        assert_eq!(matched.len(), 1);
        assert!(!matched[0].needs_backup);
        assert_eq!(matched[0].status, RepoSyncStatus::RemoteOnly);
    }
}

