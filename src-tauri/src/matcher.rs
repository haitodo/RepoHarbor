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

        matched_map.insert(
            key.clone(),
            MatchedRepo {
                id: key.clone(),
                name: gh.name.clone(),
                owner: Some(gh.owner.clone()),
                local_path: None,
                remote_url: Some(gh.clone_url.clone()),
                status: RepoSyncStatus::RemoteOnly,
                source: SourceType::GitHub,
                head_sha: None,
                last_backup,
                is_private: gh.is_private,
                is_archived: gh.is_archived,
                is_fork: gh.is_fork,
                needs_backup: true, // Remote-only は原則未取得/バックアップ必要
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
