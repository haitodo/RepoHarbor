use crate::backup::valid_file_name;
use crate::matcher::{local_id, parse_owner_repo_from_url};
use crate::models::{
    BackupChoice, BackupStateEntry, BackupStateMap, ExistingBackup, LocalRepo, MatchedRepo,
};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use uuid::Uuid;

pub fn github_repo(url: Option<&str>) -> Option<String> {
    parse_owner_repo_from_url(url?).map(|name| name.to_lowercase())
}

pub fn recorded_folder(entry: &BackupStateEntry) -> Option<&str> {
    let path = entry.repo_dir.as_deref()?;
    let name = path
        .strip_prefix("Repositories/")
        .or_else(|| path.strip_prefix("Repositories\\"))?;
    valid_file_name(name).then_some(name)
}

fn label(repo: &MatchedRepo) -> String {
    let name = repo
        .local_path
        .as_deref()
        .and_then(|path| Path::new(path).file_name()?.to_str())
        .unwrap_or(&repo.name);
    name.chars()
        .filter(|c| c.is_alphanumeric() || "-_.".contains(*c))
        .take(36)
        .collect()
}

pub fn mirror_folder(repo: &MatchedRepo) -> String {
    let digest = format!("{:x}", Sha256::digest(repo.id.as_bytes()));
    format!("{}-{}", label(repo), &digest[..24])
}

/// A folder belongs to one backup even when its worktree is moved or renamed.
pub fn available_backups(state: &BackupStateMap, locals: &[LocalRepo]) -> Vec<ExistingBackup> {
    let mut active = HashSet::new();
    let mut sources = Vec::new();
    for local in locals.iter().filter(|l| l.git_status_summary != "Offline") {
        let id = local_id(&local.path);
        if state.contains_key(&id) {
            active.insert(id.clone());
        }
        sources.push((
            id,
            local.name.to_lowercase(),
            github_repo(local.remote_url.as_deref()),
        ));
    }
    let mut counts = HashMap::new();
    for entry in state.values().filter(|e| e.source == "Local") {
        if let Some(name) = recorded_folder(entry) {
            *counts.entry(name.to_lowercase()).or_insert(0) += 1;
        }
    }
    let mut candidates = Vec::new();
    for (key, entry) in state {
        if entry.source != "Local" || active.contains(key) {
            continue;
        }
        let Some(folder) = recorded_folder(entry) else {
            continue;
        };
        if counts[&folder.to_lowercase()] != 1 {
            continue;
        }
        let previous_path = entry
            .source_path
            .as_deref()
            .or_else(|| key.strip_prefix("worktree:"));
        let previous_name = previous_path
            .and_then(|p| p.rsplit(['/', '\\']).next())
            .unwrap_or(folder)
            .to_lowercase();
        let folder_name = folder.to_lowercase();
        let suggested_for = sources
            .iter()
            .filter(|(_, name, remote)| match (&entry.github_repo, remote) {
                (Some(old), Some(new)) => old == new,
                _ => name == &previous_name || name == &folder_name,
            })
            .map(|(id, _, _)| id.clone())
            .collect();
        candidates.push(ExistingBackup {
            state_key: key.clone(),
            folder: folder.to_owned(),
            previous_path: previous_path.map(str::to_owned),
            github_repo: entry.github_repo.clone(),
            last_backup: entry.last_backup.clone(),
            suggested_for,
        });
    }
    candidates.sort_by(|a, b| a.folder.cmp(&b.folder));
    candidates
}

/// The state key indexes the current source path. The recorded output folder is the
/// persistent identity. Reserve it on disk before copying so a retry uses the same output.
pub fn bind_backup(
    repo: &MatchedRepo,
    state: &mut BackupStateMap,
    available: &[ExistingBackup],
    choice: Option<&BackupChoice>,
) -> Result<bool, String> {
    let Some(path) = repo.local_path.as_deref() else {
        return Ok(false);
    };
    if repo.id != local_id(path) {
        return Err("コピー元が変更されました。一覧を更新してください。".into());
    }
    if let Some(entry) = state.get_mut(&repo.id) {
        let folder = recorded_folder(entry)
            .filter(|_| entry.source == "Local")
            .ok_or("記録されたバックアップ先が無効です。")?;
        let switching = matches!(choice, Some(BackupChoice::Existing { folder: selected, .. }) if selected != folder);
        if repo
            .backup_folder
            .as_deref()
            .is_some_and(|expected| expected != folder)
            || ((switching || matches!(choice, Some(BackupChoice::New)))
                && repo.backup_folder.is_none())
        {
            return Err("保存先の対応が変更されました。一覧を更新してください。".into());
        }
        if !switching {
            let remote = github_repo(repo.remote_url.as_deref());
            if remote.is_some() && entry.github_repo != remote {
                entry.github_repo = remote;
                return Ok(true);
            }
            return Ok(false);
        }
    } else if repo.backup_folder.is_some() {
        return Err("このバックアップは移行されています。一覧を更新してください。".into());
    }
    let mut entry = match choice {
        Some(BackupChoice::Existing { folder, state_key }) => {
            let candidate = available
                .iter()
                .find(|c| &c.folder == folder && &c.state_key == state_key)
                .ok_or("この保存先はすでに使用中です。一覧を更新してください。")?;
            if state.get(&candidate.state_key).and_then(recorded_folder) != Some(folder) {
                return Err("引き継ぎ先が変更されました。一覧を更新してください。".into());
            }
            let mut entry = state.remove(&candidate.state_key).unwrap();
            entry.worktree_version = None;
            entry.refs_version = None;
            entry
        }
        None if available.iter().any(|c| c.suggested_for.contains(&repo.id)) => {
            return Err(
                "既存のバックアップが見つかりました。引き継ぐ保存先を選択してください。".into(),
            );
        }
        _ => {
            let id = Uuid::new_v4().simple().to_string();
            let mut folder = format!("{}-{}", label(repo), &id[..24]);
            if !valid_file_name(&folder) {
                folder.insert(0, '_');
            }
            BackupStateEntry {
                source: "Local".into(),
                repo_dir: Some(format!("Repositories/{folder}")),
                ..Default::default()
            }
        }
    };
    entry.github_repo = github_repo(repo.remote_url.as_deref()).or(entry.github_repo);
    entry.source_path = Some(path.to_owned());
    if let Some(mut displaced) = state.insert(repo.id.clone(), entry) {
        // The previously used copy stays available for a later explicit handover.
        displaced.source_path = Some(path.to_owned());
        state.insert(format!("unbound:{}", Uuid::new_v4()), displaced);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::match_repositories;

    #[test]
    fn legacy_folders_require_a_choice_and_an_active_worktree_keeps_its_own_backup() {
        let local = |path: &str| LocalRepo {
            name: "BookWeave".into(),
            path: path.into(),
            remote_url: None,
            head_sha: None,
            current_branch: None,
            git_status_summary: "Clean".into(),
            has_untracked: false,
            is_dirty: false,
            last_modified: None,
            worktree_version: None,
            refs_version: None,
        };
        let old = local("first/BookWeave");
        let moved = local("second/BookWeave");
        let old_key = local_id(&old.path);
        let old_folder = "BookWeave-b80be749c4ab0f1b3f3723fc";
        let record = |name: &str| BackupStateEntry {
            source: "Local".into(),
            repo_dir: Some(format!("Repositories/{name}")),
            bundle: Some(format!("GitMirror/{name}.bundle")),
            ..Default::default()
        };
        let mut state = BackupStateMap::from([
            ("BookWeave".into(), record("BookWeave")),
            (old_key.clone(), record(old_folder)),
        ]);
        let locals = [old, moved];
        let repos = match_repositories(&[], &locals, &state, None);
        let moved = repos.iter().find(|r| r.id != old_key).unwrap();
        let options = available_backups(&state, &locals);
        assert_eq!(options.len(), 1);
        assert_eq!(options[0].folder, "BookWeave");
        assert!(bind_backup(
            moved,
            &mut state,
            &options,
            Some(&BackupChoice::Existing {
                folder: old_folder.into(),
                state_key: old_key.clone()
            })
        )
        .is_err());
        let choose_plain = BackupChoice::Existing {
            folder: "BookWeave".into(),
            state_key: "BookWeave".into(),
        };
        // An already-backed-up source can deliberately return to the plain folder.
        let bound = repos.iter().find(|r| r.id == old_key).unwrap();
        let mut switched = state.clone();
        bind_backup(bound, &mut switched, &options, Some(&choose_plain)).unwrap();
        assert_eq!(recorded_folder(&switched[&old_key]), Some("BookWeave"));
        let remaining = available_backups(&switched, &locals);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].folder, old_folder);
        assert_eq!(
            remaining[0].previous_path.as_deref(),
            Some(locals[0].path.as_str())
        );
        assert!(bind_backup(moved, &mut switched, &options, Some(&choose_plain)).is_err());
        bind_backup(moved, &mut state, &options, Some(&choose_plain)).unwrap();
        assert_eq!(recorded_folder(&state[&old_key]), Some(old_folder));
        assert_eq!(recorded_folder(&state[&moved.id]), Some("BookWeave"));
        assert_eq!(
            state[&moved.id].bundle.as_deref(),
            Some("GitMirror/BookWeave.bundle")
        );
        assert!(!state.contains_key("BookWeave"));
        assert!(available_backups(&state, &locals).is_empty());
    }
}
