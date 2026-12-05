use crate::backup::check_local_source_needs_backup;
use crate::models::{
    BackupStateEntry, BackupStateMap, GitHubRepo, LocalRepo, MatchedRepo, RepoSyncStatus,
    SourceType,
};
use chrono::TimeZone;
use std::collections::HashMap;

use crate::repo_storage::{mirror_folder, recorded_folder};
use std::path::{Path, PathBuf};

pub fn local_id(path: &str) -> String {
    let path = if cfg!(windows) {
        path.replace('\\', "/").to_lowercase()
    } else {
        path.to_owned()
    };
    format!("worktree:{path}")
}

pub fn output_paths(
    repo: &MatchedRepo,
    dest: &Path,
    entry: Option<&BackupStateEntry>,
) -> Option<(PathBuf, PathBuf)> {
    let (name, suffix) = if repo.local_path.is_some() {
        (recorded_folder(entry?)?.to_owned(), "bundle")
    } else {
        (mirror_folder(repo), "git")
    };
    Some((
        dest.join("Repositories").join(&name),
        dest.join("GitMirror").join(format!("{name}.{suffix}")),
    ))
}

pub fn outputs_exist(repo: &MatchedRepo, dest: &Path, state: Option<&BackupStateEntry>) -> bool {
    let Some((source, history)) = output_paths(repo, dest, state) else {
        return false;
    };
    if repo.local_path.is_some() {
        source.is_dir()
            && (history.is_file()
                || state.is_some_and(|s| s.refs_version.as_deref() == Some("empty")))
    } else {
        history.join("HEAD").is_file()
    }
}

pub fn local_changed(
    local: &LocalRepo,
    state: Option<&BackupStateEntry>,
    excludes: &[String],
) -> bool {
    state.is_none_or(|s| {
        local.worktree_version.is_none()
            || s.worktree_version != local.worktree_version
            || s.refs_version != local.refs_version
            || s.excludes != excludes
    })
}

/// 日時文字列を Unix timestamp (秒) に柔軟に変換
fn parse_date_to_timestamp(date_str: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let s = date_str.trim();
    if s.is_empty() {
        return None;
    }

    // 1. RFC3339 / ISO8601 (タイムゾーンオフセット指定あり)
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.to_utc());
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
                return Some(dt.to_utc());
            }
            return Some(naive.and_utc());
        }
    }

    None
}

pub fn match_repositories(
    github_repos: &[GitHubRepo],
    local_repos: &[LocalRepo],
    backup_state: &BackupStateMap,
    backup_dest: Option<&str>,
) -> Vec<MatchedRepo> {
    match_with_excludes(
        github_repos,
        local_repos,
        backup_state,
        backup_dest,
        &[],
        true,
    )
}

fn latest_local_backups(state: &BackupStateMap) -> HashMap<String, &String> {
    let mut backups = HashMap::<String, &String>::new();
    for entry in state.values().filter(|entry| entry.source == "Local") {
        let (Some(remote), Some(date)) = (&entry.github_repo, &entry.last_backup) else {
            continue;
        };
        backups
            .entry(remote.to_lowercase())
            .and_modify(|current| {
                if parse_date_to_timestamp(date) > parse_date_to_timestamp(current) {
                    *current = date;
                }
            })
            .or_insert(date);
    }
    backups
}

pub fn match_with_excludes(
    github_repos: &[GitHubRepo],
    local_repos: &[LocalRepo],
    backup_state: &BackupStateMap,
    backup_dest: Option<&str>,
    excludes: &[String],
    check_local_files: bool,
) -> Vec<MatchedRepo> {
    match_with_catalog(
        github_repos,
        local_repos,
        backup_state,
        backup_dest,
        excludes,
        check_local_files,
        None,
    )
}

pub(crate) fn match_with_catalog(
    github_repos: &[GitHubRepo],
    local_repos: &[LocalRepo],
    backup_state: &BackupStateMap,
    backup_dest: Option<&str>,
    excludes: &[String],
    check_local_files: bool,
    catalog: Option<&crate::catalog::Catalog>,
) -> Vec<MatchedRepo> {
    let mut remotes: HashMap<_, _> = github_repos
        .iter()
        .map(|g| (format!("{}/{}", g.owner, g.name).to_lowercase(), g))
        .collect();
    let mut entries = Vec::with_capacity(local_repos.len() + github_repos.len());
    let mut unique_names = HashMap::new();
    for (key, gh) in &remotes {
        unique_names
            .entry(gh.name.to_lowercase())
            .and_modify(|v| *v = None)
            .or_insert(Some(key.clone()));
    }
    let mut local_names = HashMap::new();
    let known_remotes: std::collections::HashSet<_> = local_repos
        .iter()
        .filter_map(|l| {
            parse_owner_repo_from_url(l.remote_url.as_deref()?).map(|v| v.to_lowercase())
        })
        .collect();
    for local in local_repos {
        *local_names.entry(local.name.to_lowercase()).or_insert(0) += 1;
    }
    for local in local_repos {
        let remote = local
            .remote_url
            .as_deref()
            .and_then(parse_owner_repo_from_url);
        let key = remote.as_ref().map(|s| s.to_lowercase()).or_else(|| {
            let name = local.name.to_lowercase();
            if local.remote_url.is_some() || local_names[&name] != 1 {
                return None;
            }
            unique_names
                .get(&name)?
                .as_ref()
                .filter(|k| !known_remotes.contains(*k))
                .cloned()
        });
        let gh = key.and_then(|key| remotes.remove(&key));
        entries.push((Some(local), gh, remote));
    }
    entries.extend(
        remotes
            .into_iter()
            .map(|(key, gh)| (None, Some(gh), Some(key))),
    );
    let dest = backup_dest
        .filter(|p| !p.trim().is_empty())
        .map(Path::new)
        .filter(|p| p.is_dir());
    let legacy: HashMap<_, _> = backup_state
        .iter()
        .map(|(k, v)| (k.to_lowercase(), v))
        .collect();
    let local_backups = latest_local_backups(backup_state);
    let mut names = HashMap::new();
    for (local, gh, remote) in &entries {
        let name = gh
            .map(|g| g.name.as_str())
            .or_else(|| remote.as_deref()?.split_once('/').map(|(_, name)| name))
            .or_else(|| local.map(|l| l.name.as_str()))
            .unwrap();
        *names.entry(name.to_lowercase()).or_insert(0) += 1;
    }
    let mut result = Vec::with_capacity(entries.len());
    for (local, gh, remote) in entries {
        let name = gh
            .map(|g| &g.name)
            .or_else(|| local.map(|l| &l.name))
            .unwrap();
        let id = local
            .map(|l| local_id(&l.path))
            .unwrap_or_else(|| format!("github:{}", remote.as_deref().unwrap()));
        let state = backup_state.get(&id);
        let remote_key = gh
            .map(|g| format!("{}/{}", g.owner, g.name).to_lowercase())
            .or_else(|| remote.as_ref().map(|key| key.to_lowercase()));
        let legacy_name = remote_key
            .as_deref()
            .and_then(|key| key.split_once('/').map(|(_, name)| name))
            .unwrap_or(name)
            .to_lowercase();
        let legacy_by_remote = remote_key.as_ref().and_then(|key| legacy.get(key).copied());
        let legacy_by_name = legacy
            .get(&legacy_name)
            .copied()
            .filter(|_| names.get(&legacy_name) == Some(&1));
        let legacy_for_source = |source| {
            [legacy_by_remote, legacy_by_name]
                .into_iter()
                .flatten()
                .find(|entry| {
                    entry.source == source
                        && entry.github_repo.as_deref().is_none_or(|key| {
                            remote_key
                                .as_deref()
                                .is_some_and(|remote| remote.eq_ignore_ascii_case(key))
                        })
                })
        };
        let mirror_state = remote_key.as_ref().and_then(|key| {
            backup_state
                .get(&format!("github:{key}"))
                .filter(|entry| entry.source == "GitHub")
                .or_else(|| legacy_for_source("GitHub"))
        });
        let local_state = state
            .filter(|entry| entry.source == "Local")
            .or_else(|| legacy_for_source("Local"));
        let display_state = if local.is_some() {
            local_state
        } else {
            mirror_state
        };
        let local_last_backup = if local.is_some() {
            local_state.and_then(|s| s.last_backup.as_ref())
        } else {
            remote_key
                .as_ref()
                .and_then(|key| local_backups.get(key).copied())
                .or_else(|| local_state.and_then(|s| s.last_backup.as_ref()))
        }
        .cloned();
        let github_mirror_last_fetched = mirror_state.and_then(|s| s.last_backup.clone());
        let last_backup = display_state.and_then(|s| s.last_backup.clone());
        let mut repo = MatchedRepo {
            id,
            sync_deletions: true,
            sync_revision: None,
            name: name.clone(),
            owner: gh
                .map(|g| g.owner.clone())
                .or_else(|| Some(remote.as_ref()?.split_once('/')?.0.to_owned())),
            local_path: local.map(|l| l.path.clone()),
            remote_url: gh
                .map(|g| g.clone_url.clone())
                .or_else(|| local?.remote_url.clone()),
            source: if local.is_none() {
                SourceType::GitHub
            } else if gh.is_some() {
                SourceType::Both
            } else {
                SourceType::Local
            },
            status: RepoSyncStatus::BackupNeeded,
            head_sha: local.and_then(|l| l.head_sha.clone()),
            is_private: gh.is_some_and(|g| g.is_private),
            is_archived: gh.is_some_and(|g| g.is_archived),
            is_fork: gh.is_some_and(|g| g.is_fork),
            needs_backup: local.map_or_else(
                || check_github_needs_backup(last_backup.as_deref(), &gh.unwrap().updated_at),
                |l| local_changed(l, state, excludes),
            ),
            local_git_status: local.map(|l| l.git_status_summary.clone()),
            last_backup,
            local_last_backup,
            github_mirror_last_fetched,
            backup_path: None,
            backup_folder: state
                .filter(|s| s.source == "Local")
                .and_then(recorded_folder)
                .map(str::to_owned),
        };
        if let Some(dest) = dest {
            repo.needs_backup |= state.is_none() || !outputs_exist(&repo, dest, state);
            if let Some(local) = local.filter(|l| {
                check_local_files && !repo.needs_backup && l.git_status_summary != "Offline"
            }) {
                if let Some((source, _)) = output_paths(&repo, dest, state) {
                    repo.needs_backup = check_local_source_needs_backup(
                        Path::new(&local.path),
                        &source,
                        excludes,
                        (!local.is_dirty).then_some(state.is_some_and(|s| s.sync_scope.is_some())),
                        catalog,
                        false,
                    );
                }
            }
            repo.backup_path = display_state
                .and_then(|s| {
                    s.repo_dir
                        .iter()
                        .chain(&s.bundle)
                        .map(|p| dest.join(p))
                        .find(|p| p.exists())
                })
                .map(|p| p.to_string_lossy().into_owned());
        }
        repo.set_needs_backup(repo.needs_backup);
        result.push(repo);
    }
    result.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    result
}

pub fn parse_owner_repo_from_url(url: &str) -> Option<String> {
    let url = url.trim();
    let path = if let Some(rest) = url.strip_prefix("git@github.com:") {
        rest.to_owned()
    } else {
        let parsed = reqwest::Url::parse(url).ok()?;
        if !parsed.host_str()?.eq_ignore_ascii_case("github.com") {
            return None;
        }
        parsed.path().trim_start_matches('/').to_owned()
    };
    let trimmed = path.trim_end_matches('/');
    let (owner, repo) = trimmed
        .strip_suffix(".git")
        .unwrap_or(trimmed)
        .split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// GitHub リポジトリのバックアップ必要性を判定
fn check_github_needs_backup(last_backup: Option<&str>, updated_at: &str) -> bool {
    let last_backup_str = match last_backup {
        Some(s) => s,
        None => return true, // バックアップ履歴がない場合は要バックアップ
    };

    let updated_time = parse_date_to_timestamp(updated_at);
    let backup_time = parse_date_to_timestamp(last_backup_str);

    if let (Some(u_ts), Some(b_ts)) = (updated_time, backup_time) {
        u_ts > b_ts
    } else {
        true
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
                ..Default::default()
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
        assert_eq!(
            matched[0].github_mirror_last_fetched.as_deref(),
            Some("2026-08-05T22:42:27")
        );
        assert!(!matched[0].needs_backup);
        assert_eq!(matched[0].status, RepoSyncStatus::RemoteOnly);
    }

    #[test]
    fn shows_both_backup_dates_as_the_checkout_appears_and_disappears() {
        let mirror_date = "2026-08-01T00:00:00Z";
        let local_date = "2026-08-02T00:00:00Z";
        let remote = GitHubRepo {
            name: "demo".into(),
            owner: "Team".into(),
            clone_url: "https://github.com/Team/demo.git".into(),
            ssh_url: String::new(),
            default_branch: "main".into(),
            is_private: false,
            is_archived: false,
            is_fork: false,
            updated_at: mirror_date.into(),
            visibility: "public".into(),
        };
        let local = LocalRepo {
            name: "renamed-worktree".into(),
            path: "work/renamed-worktree".into(),
            remote_url: Some("git@github.com:team/demo.git".into()),
            current_branch: None,
            head_sha: None,
            git_status_summary: "Clean".into(),
            has_untracked: false,
            is_dirty: false,
            last_modified: None,
            worktree_version: Some("clean".into()),
            refs_version: Some("empty".into()),
        };
        let mut state = BackupStateMap::from([(
            "github:team/demo".into(),
            BackupStateEntry {
                source: "GitHub".into(),
                last_backup: Some(mirror_date.into()),
                ..Default::default()
            },
        )]);
        let remotes = std::slice::from_ref(&remote);
        let locals = std::slice::from_ref(&local);

        let matched = match_repositories(remotes, locals, &state, None);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].source, SourceType::Both);
        assert!(matched[0].needs_backup);
        assert_eq!(matched[0].local_last_backup, None);
        assert_eq!(
            matched[0].github_mirror_last_fetched.as_deref(),
            Some(mirror_date)
        );

        state.insert(
            local_id(&local.path),
            BackupStateEntry {
                source: "Local".into(),
                github_repo: Some("Team/demo".into()),
                last_backup: Some(local_date.into()),
                ..Default::default()
            },
        );
        let matched = match_repositories(&[], locals, &state, None);
        assert_eq!(matched[0].last_backup.as_deref(), Some(local_date));
        assert_eq!(
            matched[0].github_mirror_last_fetched.as_deref(),
            Some(mirror_date)
        );

        let matched = match_repositories(remotes, &[], &state, None);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].source, SourceType::GitHub);
        assert_eq!(matched[0].last_backup.as_deref(), Some(mirror_date));
        assert_eq!(matched[0].local_last_backup.as_deref(), Some(local_date));
    }

    #[test]
    fn same_names_use_independent_ids_outputs_and_history() {
        let make_remote = |owner: &str| GitHubRepo {
            name: "demo".into(),
            owner: owner.into(),
            clone_url: format!("https://github.com/{owner}/demo.git"),
            ssh_url: String::new(),
            default_branch: "main".into(),
            is_private: false,
            is_archived: false,
            is_fork: false,
            updated_at: "2026-01-01T00:00:00Z".into(),
            visibility: "public".into(),
        };
        let make_local = |path: &str| LocalRepo {
            name: "demo".into(),
            path: path.into(),
            remote_url: Some("https://github.com/a/demo.git".into()),
            current_branch: None,
            head_sha: None,
            git_status_summary: "Clean".into(),
            has_untracked: false,
            is_dirty: false,
            last_modified: None,
            worktree_version: Some("clean".into()),
            refs_version: Some("empty".into()),
        };
        let repos = match_repositories(
            &[make_remote("a"), make_remote("b")],
            &[make_local("first/demo"), make_local("second/demo")],
            &BackupStateMap::new(),
            None,
        );
        assert_eq!(repos.len(), 3);
        let mut state = BackupStateMap::new();
        state.insert(
            "github:a/demo".into(),
            BackupStateEntry {
                last_backup: Some("2026-01-01T00:00:00Z".into()),
                source: "GitHub".into(),
                ..Default::default()
            },
        );
        let matched = match_repositories(
            &[make_remote("a"), make_remote("b")],
            &[make_local("first/demo"), make_local("second/demo")],
            &state,
            None,
        );
        assert!(matched.iter().all(|repo| {
            repo.github_mirror_last_fetched.is_some() == repo.local_path.is_some()
        }));
        for repo in &repos {
            crate::repo_storage::bind_backup(repo, &mut state, &[], None).unwrap();
        }
        assert_eq!(
            repos
                .iter()
                .map(|r| output_paths(r, Path::new("backup"), state.get(&r.id))
                    .unwrap()
                    .1)
                .collect::<std::collections::HashSet<_>>()
                .len(),
            3
        );
        assert_eq!(
            repos
                .iter()
                .filter(|r| r.source == SourceType::Both)
                .count(),
            1
        );
        assert!(repos
            .iter()
            .find(|r| r.owner.as_deref() == Some("b"))
            .unwrap()
            .local_path
            .is_none());
    }

    #[test]
    fn matches_github_remote_transports() {
        for url in [
            "https://github.com/acme/demo.git",
            "git@github.com:acme/demo.git",
            "ssh://git@github.com/acme/demo.git",
        ] {
            assert_eq!(parse_owner_repo_from_url(url).as_deref(), Some("acme/demo"));
        }
        assert_eq!(
            parse_owner_repo_from_url("https://example.org/acme/demo"),
            None
        );
    }
}
