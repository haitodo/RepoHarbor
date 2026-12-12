use super::*;
#[cfg(windows)]
use crate::catalog::Catalog;
use crate::matcher::match_repositories;
use crate::models::GitHubRepo;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = git_output(
        create_silent_command("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args),
    )
    .unwrap();
    String::from_utf8(output).unwrap()
}

fn repository() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("backup");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&root).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    for i in 0..12 {
        fs::write(source.join(format!("file{i}")), b"original").unwrap();
    }
    git(&source, &["add", "."]);
    git(&source, &["commit", "-qm", "initial"]);
    (temp, source, root)
}

#[cfg(windows)]
fn save(
    source: &Path,
    root: &Path,
    state: &mut BackupStateMap,
    sync: bool,
) -> (MatchedRepo, BackupResult) {
    let base = root.to_str().unwrap();
    let local = inspect_git_repository(source).unwrap();
    let mut repo = match_repositories(&[], &[local], state, Some(base))
        .pop()
        .unwrap();
    repo.sync_deletions = sync;
    let _lock = crate::state::lock_repository_destination(root).unwrap();
    let catalog = Catalog::open_with_ledger(root).unwrap();
    assert!(catalog.ledger().is_some());
    let cache = crate::journal::Cache::new(root.parent().unwrap().join("cache"));
    BODY_COMPARISONS.set(0);
    let result = perform_backup_single_with_progress(
        &repo,
        base,
        BackupOptions {
            catalog: Some(&catalog),
            journal: Some(&cache),
            ..Default::default()
        },
        None,
        state,
        &|_| Ok(()),
        |_, _, _, _, _| {},
    );
    catalog.commit().unwrap();
    (repo, result)
}

#[cfg(windows)]
#[test]
fn failed_additive_copy_keeps_previous_bundle_and_tag_on_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_temp, source, root) = repository();
    let mut state = BackupStateMap::new();
    git(&source, &["tag", "release"]);
    let (repo, first) = save(&source, &root, &mut state, false);
    assert!(first.success && first.bundle_created, "{}", first.message);
    let (work, bundle) = output_paths(&repo, &root, state.get(&repo.id)).unwrap();
    let original = fs::read(&bundle).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(work.join("file0"))
        .unwrap();
    git(&source, &["tag", "-d", "release"]);
    fs::write(source.join("file0"), b"changed and longer").unwrap();
    let (_, failed) = save(&source, &root, &mut state, false);
    drop(lock);
    assert!(!failed.success && !failed.bundle_created);
    assert_eq!(fs::read(&bundle).unwrap(), original);
    git(&source, &["tag", "release"]);
    let (_, retry) = save(&source, &root, &mut state, false);
    assert!(retry.success, "{}", retry.message);
    assert_eq!(fs::read(work.join("file0")).unwrap(), b"changed and longer");
    assert!(
        git(&source, &["bundle", "list-heads", bundle.to_str().unwrap()])
            .contains("refs/tags/release")
    );
    assert!(save(&source, &root, &mut state, false).1.skipped);
}

#[cfg(windows)]
#[test]
fn worktree_edit_does_not_reread_clean_neighbors() {
    for sync in [false, true] {
        let (_temp, source, root) = repository();
        let mut state = BackupStateMap::new();
        let (repo, first) = save(&source, &root, &mut state, sync);
        assert!(first.success, "{}", first.message);
        let (work, _) = output_paths(&repo, &root, state.get(&repo.id)).unwrap();
        assert!(save(&source, &root, &mut state, sync).1.skipped);
        assert_eq!(BODY_COMPARISONS.get(), 0);
        fs::write(source.join("file0"), b"changed and longer").unwrap();
        let (_, changed) = save(&source, &root, &mut state, sync);
        assert!(changed.success, "{}", changed.message);
        assert_eq!(
            (changed.source_files_copied, changed.files_skipped),
            (1, 11)
        );
        assert_eq!(BODY_COMPARISONS.get(), 0, "sync={sync}");
        assert_eq!(fs::read(work.join("file0")).unwrap(), b"changed and longer");
        // A staged-only edit with the same timestamp must still be detected.
        let stamp =
            FileTime::from_last_modification_time(&source.join("file0").metadata().unwrap());
        fs::write(source.join("file0"), b"changed and LONGER").unwrap();
        set_file_mtime(source.join("file0"), stamp).unwrap();
        git(&source, &["add", "file0"]);
        let (_, staged) = save(&source, &root, &mut state, sync);
        assert!(staged.success, "{}", staged.message);
        assert_eq!(BODY_COMPARISONS.get(), 1);
        assert_eq!(fs::read(work.join("file0")).unwrap(), b"changed and LONGER");
    }
}

#[cfg(windows)]
#[test]
fn identical_timestamps_do_not_hide_reverted_or_committed_edits() {
    let (_temp, source, root) = repository();
    let mut state = BackupStateMap::new();
    let (repo, first) = save(&source, &root, &mut state, false);
    assert!(first.success, "{}", first.message);
    let (work, _) = output_paths(&repo, &root, state.get(&repo.id)).unwrap();
    let file = source.join("file0");
    let stamp = FileTime::from_last_modification_time(&file.metadata().unwrap());
    let verify = |state: &mut BackupStateMap, expected: &[u8]| {
        set_file_mtime(&file, stamp).unwrap();
        let (_, result) = save(&source, &root, state, false);
        assert!(result.success, "{}", result.message);
        assert_eq!(fs::read(work.join("file0")).unwrap(), expected);
    };
    fs::write(&file, b"modified").unwrap();
    git(&source, &["add", "file0"]);
    verify(&mut state, b"modified");
    git(
        &source,
        &[
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "file0",
        ],
    );
    verify(&mut state, b"original");
    fs::write(&file, b"newbytes").unwrap();
    git(&source, &["commit", "-qam", "replace content"]);
    verify(&mut state, b"newbytes");
}

#[test]
fn additive_mirror_checks_live_refs_even_when_list_is_stale() {
    let (temp, source, root) = repository();
    // A local bundle serves real git clone, ls-remote and fetch without a server.
    let remote = temp.path().join("remote.bundle");
    let publish = || {
        git(
            &source,
            &["bundle", "create", remote.to_str().unwrap(), "--all"],
        )
    };
    publish();
    let remote = GitHubRepo {
        name: "demo".into(),
        owner: "test".into(),
        clone_url: remote.to_str().unwrap().into(),
        ssh_url: String::new(),
        default_branch: "main".into(),
        is_private: false,
        is_archived: false,
        is_fork: false,
        updated_at: "2000-01-01T00:00:00Z".into(),
        visibility: "public".into(),
    };
    let mut state = BackupStateMap::new();
    let base = root.to_str().unwrap();
    let current = |state: &BackupStateMap| {
        let mut repo = match_repositories(std::slice::from_ref(&remote), &[], state, Some(base))
            .pop()
            .unwrap();
        repo.sync_deletions = false;
        repo
    };
    let initial = perform_backup_single(&current(&state), base, &[], None, &mut state);
    assert!(initial.success, "{}", initial.message);
    git(&source, &["commit", "--allow-empty", "-qm", "next"]);
    publish();
    let repo = current(&state);
    assert!(!repo.needs_backup);
    let (_, mirror) = output_paths(&repo, &root, None).unwrap();
    let update = perform_backup_single(&repo, base, &[], None, &mut state);
    assert!(update.success && !update.skipped, "{}", update.message);
    assert_eq!(git(&source, &["show-ref"]), git(&mirror, &["show-ref"]));
    assert!(perform_backup_single(&current(&state), base, &[], None, &mut state).skipped);
}
