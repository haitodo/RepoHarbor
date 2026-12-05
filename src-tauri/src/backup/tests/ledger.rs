use super::*;
use crate::catalog::Catalog;

fn save(
    target: &mut CustomBackupTarget,
    root: &Path,
    strict: bool,
    confirm: &ConfirmSync<'_>,
) -> BackupResult {
    let _guard = crate::state::lock_repository_destination(root).unwrap();
    let catalog = Catalog::open_with_ledger(root).unwrap();
    assert!(catalog.ledger().is_some());
    let result = backup_custom_target(
        target,
        root.to_str().unwrap(),
        BackupOptions {
            catalog: Some(&catalog),
            compare_contents: strict,
            ..Default::default()
        },
        confirm,
        |_, _, _, _, _| {},
    );
    catalog.commit().unwrap();
    result
}

fn needed(target: &CustomBackupTarget, root: &Path, strict: bool) -> bool {
    let catalog = Catalog::status(root).unwrap().unwrap();
    custom_target_needs_backup(
        target,
        root.to_str().unwrap(),
        BackupOptions {
            catalog: Some(&catalog),
            compare_contents: strict,
            ..Default::default()
        },
    )
}

#[test]
fn strict_noop_and_cancelled_sync_preserve_overlapping_snapshots() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("backup");
    let source = temp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&source).unwrap();
    let file = source.join("one");
    fs::write(&file, b"same").unwrap();
    let mut a = custom_folder(&source);
    a.sync_deletions = false;
    let mut b = a.clone();
    b.id.push_str("-second");
    let approve = |_| Ok(());
    assert_eq!(save(&mut a, &root, false, &approve).source_files_copied, 1);
    let output = resolve_custom_target_dest_root(&a, root.to_str().unwrap()).unwrap();

    // B can adopt the existing bytes without invalidating A. A full verification
    // and a cancelled first mirror preview must leave both snapshots usable.
    assert!(save(&mut b, &root, false, &approve).skipped);
    assert!(save(&mut a, &root, true, &approve).skipped);
    b.sync_deletions = true;
    assert!(save(&mut b, &root, false, &|_| Err(sync::CANCELLED.into())).cancelled);
    b.sync_deletions = false;
    fs::remove_file(output.join("one")).unwrap();
    for target in [&a, &b] {
        assert!(!needed(target, &root, false));
        assert!(needed(target, &root, true));
    }
    assert_eq!(save(&mut a, &root, true, &approve).source_files_copied, 1);
    // After the repair B must physically verify the shared output.
    fs::remove_file(output.join("one")).unwrap();
    assert!(needed(&b, &root, false));
}

#[test]
fn old_new_file_and_modified_file_are_the_only_copies_after_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("backup");
    let source = temp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&source).unwrap();
    for name in ["keep", "changed"] {
        fs::write(source.join(name), b"initial").unwrap();
    }
    let mut target = custom_folder(&source);
    let approve = |_| Ok(());
    assert_eq!(
        save(&mut target, &root, false, &approve).source_files_copied,
        2
    );
    let output = resolve_custom_target_dest_root(&target, root.to_str().unwrap()).unwrap();
    set_file_mtime(
        output.join("keep"),
        FileTime::from_unix_time(1_600_000_000, 0),
    )
    .unwrap();
    fs::write(source.join("changed"), b"modified").unwrap();
    fs::write(source.join("new"), b"old timestamp").unwrap();
    set_file_mtime(
        source.join("new"),
        FileTime::from_unix_time(1_500_000_000, 0),
    )
    .unwrap();
    assert!(needed(&target, &root, false));
    let result = save(&mut target, &root, false, &approve);
    assert!(result.success, "{}", result.message);
    assert_eq!((result.source_files_copied, result.files_skipped), (2, 1));
    assert_eq!(fs::read(output.join("new")).unwrap(), b"old timestamp");
    assert_eq!(fs::read(output.join("changed")).unwrap(), b"modified");
    assert!(save(&mut target, &root, false, &approve).skipped);
}

#[test]
fn legacy_status_strictly_checks_existing_payload_without_creating_a_ledger() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("backup");
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    let mut target = custom_folder(&source);
    target.sync_deletions = false;
    let output = resolve_custom_target_dest_root(&target, root.to_str().unwrap()).unwrap();
    fs::create_dir_all(&output).unwrap();
    let stamp = FileTime::from_unix_time(1_700_000_000, 123_456_700);
    for (dir, bytes) in [(&source, b"new"), (&output, b"old")] {
        fs::write(dir.join("data"), bytes).unwrap();
        set_file_mtime(dir.join("data"), stamp).unwrap();
    }
    assert!(needed(&target, &root, false));
    assert!(!root.join("Config").exists());
    assert_eq!(fs::read(output.join("data")).unwrap(), b"old");
}

#[test]
fn journal_gaps_and_partial_publications_reconcile_physical_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("backup");
    let source = temp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&source).unwrap();
    let mut target = custom_folder(&source);
    target.sync_deletions = false;
    let dest = resolve_custom_target_dest_root(&target, root.to_str().unwrap()).unwrap();
    let stamp = FileTime::from_unix_time(1_700_000_000, 123_456_700);
    let write = |dir: &Path, name: &str, bytes: &[u8]| {
        fs::write(dir.join(name), bytes).unwrap();
        set_file_mtime(dir.join(name), stamp).unwrap();
    };
    write(&source, "one", b"old");
    write(&source, "two", b"old");
    let _guard = crate::state::lock_repository_destination(&root).unwrap();
    let catalog = Catalog::open_with_ledger(&root).unwrap();
    let ledger = catalog.ledger().unwrap();
    let payload = custom_payload(&target, &dest, &[]).unwrap();
    let run = |token: Option<&str>, base: Option<&str>| {
        payload
            .run(
                ledger,
                &catalog,
                false,
                false,
                || {
                    let mut observation = custom_observation(&target, &dest, &[], None)?;
                    observation.token = token.map(str::to_owned);
                    observation.delta =
                        base.map(|base| (base.to_owned(), HashSet::from([PathBuf::from("one")])));
                    Ok(observation)
                },
                &|_| Ok(()),
                &mut CopyMetrics::default(),
                || Ok(()),
                |_, _| {},
            )
            .unwrap()
            .stats
    };
    assert_eq!(run(Some("start"), None).copied, 2);
    write(&source, "two", b"new");
    // This delta starts after the saved position, so even "two" must be compared.
    assert_eq!(run(Some("next"), Some("missed")).copied, 1);
    write(&source, "one", b"new");
    assert_eq!(run(None, None).copied, 1);
    ledger.begin(&payload.id, &dest).unwrap();
    write(&source, "one", b"end");
    write(&source, "two", b"end");
    write(&dest, "one", b"end"); // interrupted after publishing just the first file
    let retry = run(None, None);
    assert_eq!((retry.copied, retry.skipped), (1, 1));
    assert_eq!(fs::read(dest.join("two")).unwrap(), b"end");
    assert_eq!(run(None, None).copied, 0);
}

#[test]
fn custom_output_cannot_write_into_control_or_retirement_directories() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("backup");
    let source = temp.path().join("source");
    fs::write(&source, b"backup").unwrap();
    let mut target = custom_folder(&source);
    target.is_directory = false;
    for directory in [
        root.join("Config"),
        root.join("GitMirror"),
        root.join("Files").join(sync::RETIRED_FOLDER),
    ] {
        fs::create_dir_all(&directory).unwrap();
        target.custom_destination = Some(directory.to_str().unwrap().into());
        let result = save(&mut target, &root, false, &|_| Ok(()));
        assert!(!result.success);
        assert!(!directory.join("source").exists());
    }
}

#[test]
fn additive_replacement_confirms_only_the_conflicting_selected_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("backup");
    let dest = root.join("Files");
    fs::create_dir_all(dest.join("selected")).unwrap();
    fs::write(dest.join("selected").join("previous"), b"previous").unwrap();
    fs::create_dir(dest.join("unrelated")).unwrap();
    fs::write(dest.join("unrelated").join("keep"), b"keep").unwrap();
    let input = temp.path().join("input");
    fs::write(&input, b"new").unwrap();
    let mut target = custom_folder(&input);
    target.is_directory = false;
    target.source_names = vec!["selected".into()];
    target.custom_destination = Some(dest.to_str().unwrap().into());
    let cancelled = save(&mut target, &root, false, &|preview| {
        assert_eq!(preview.items.len(), 2);
        assert!(preview.items.iter().all(|p| p.starts_with("selected")));
        Err(sync::CANCELLED.into())
    });
    assert!(cancelled.cancelled, "{}", cancelled.message);
    assert!(dest.join("selected").join("previous").is_file());
    let result = save(&mut target, &root, false, &|_| Ok(()));
    assert!(result.success, "{}", result.message);
    assert_eq!(result.retired_entries, 2);
    assert_eq!(fs::read(dest.join("selected")).unwrap(), b"new");
    assert_eq!(
        fs::read(dest.join("unrelated").join("keep")).unwrap(),
        b"keep"
    );
    assert!(save(&mut target, &root, false, &|_| panic!("already reconciled")).skipped);
}

#[cfg(windows)]
#[test]
fn additive_case_only_directory_rename_preserves_unrelated_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("backup");
    let source = temp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(source.join("lower")).unwrap();
    let mut target = custom_folder(&source);
    target.sync_deletions = false;
    assert!(save(&mut target, &root, false, &|_| Ok(())).success);
    let dest = resolve_custom_target_dest_root(&target, root.to_str().unwrap()).unwrap();
    fs::write(dest.join("retain"), b"keep").unwrap();
    fs::rename(source.join("lower"), source.join("UPPER-TEMP")).unwrap();
    fs::rename(source.join("UPPER-TEMP"), source.join("LOWER")).unwrap();
    assert!(needed(&target, &root, false));
    let result = save(&mut target, &root, false, &|preview| {
        assert_eq!(preview.items, ["lower/"]);
        Ok(())
    });
    assert!(result.success, "{}", result.message);
    assert_eq!(result.retired_entries, 1);
    assert!(fs::read_dir(&dest)
        .unwrap()
        .any(|e| e.unwrap().file_name() == "LOWER"));
    assert!(dest.join("retain").is_file());
    assert!(!needed(&target, &root, false));
}

#[test]
fn selected_files_survive_reopen_and_shared_output_is_revalidated() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("destination");
    let output = root.join("Files");
    fs::create_dir_all(&output).unwrap();
    let mut targets = Vec::new();
    for (id, bytes) in [("source-a", b"one"), ("source-b", b"two")] {
        let source = temp.path().join(id);
        fs::write(&source, bytes).unwrap();
        set_file_mtime(
            &source,
            FileTime::from_unix_time(1_700_000_000, 123_456_700),
        )
        .unwrap();
        let mut target = custom_folder(&source);
        target.id = id.into();
        target.is_directory = false;
        target.source_paths = vec![target.path.clone(), target.path.clone()];
        target.source_names = vec!["shared".into(), id.into()];
        target.custom_destination = Some(output.to_str().unwrap().into());
        targets.push(target);
    }
    let approve = |_| Ok(());
    for target in &mut targets {
        let result = save(target, &root, false, &approve);
        assert!(result.success, "{}", result.message);
        assert_eq!(result.source_files_copied, 2);
        assert!(!needed(target, &root, false));
    }
    assert!(needed(&targets[0], &root, false));
    let restored = save(&mut targets[0], &root, false, &approve);
    assert!(restored.success, "{}", restored.message);
    assert_eq!(restored.source_files_copied, 1);
    let previous = targets[0].last_backup.clone();
    fs::remove_file(output.join("shared")).unwrap();
    assert!(!needed(&targets[0], &root, false));
    assert!(save(&mut targets[0], &root, false, &approve).skipped);
    assert_eq!(targets[0].last_backup, previous);
    assert!(needed(&targets[0], &root, true));
    assert!(!output.join("shared").exists());
    assert_eq!(
        save(&mut targets[0], &root, true, &approve).source_files_copied,
        1
    );
    assert_eq!(fs::read(output.join("shared")).unwrap(), b"one");
}

#[test]
fn enabling_deletion_sync_requires_confirmation_and_preserves_empty_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("destination");
    let src = temp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::write(src.join("old"), b"keep").unwrap();
    let mut target = custom_folder(&src);
    target.sync_deletions = false;
    let approve = |_| Ok(());
    let result = save(&mut target, &root, false, &approve);
    assert!(result.success, "{}", result.message);
    let dest = resolve_custom_target_dest_root(&target, root.to_str().unwrap()).unwrap();
    fs::remove_file(src.join("old")).unwrap();
    assert!(save(&mut target, &root, false, &approve).skipped);
    target.sync_deletions = true;
    assert!(needed(&target, &root, false));
    let cancelled = save(&mut target, &root, false, &|_| Err(sync::CANCELLED.into()));
    assert!(cancelled.cancelled, "{}", cancelled.message);
    assert_eq!(fs::read(dest.join("old")).unwrap(), b"keep");
    let retired = save(&mut target, &root, false, &approve);
    assert!(retired.success, "{}", retired.message);
    assert_eq!(retired.retired_entries, 1);
    assert!(!dest.join("old").exists());
    assert!(dest.join("empty").is_dir());
    assert!(!needed(&target, &root, false));
}

#[test]
fn git_worktree_ledger_keeps_bundle_and_checks_repeated_dirty_edits() {
    use crate::matcher::{match_repositories, output_paths};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("repo");
    let root = temp.path().join("destination");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&root).unwrap();
    let git = |args: &[&str]| {
        let out = create_silent_command("git")
            .current_dir(&source)
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    let tracked = source.join("saved");
    fs::write(&tracked, b"committed").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "baseline"]);
    let base = root.to_str().unwrap();
    let mut state = BackupStateMap::new();
    let run = |state: &mut BackupStateMap| {
        let local = inspect_git_repository(&source).unwrap();
        let mut repo = match_repositories(&[], &[local], state, Some(base))
            .pop()
            .unwrap();
        repo.sync_deletions = false;
        let _guard = crate::state::lock_repository_destination(&root).unwrap();
        let catalog = Catalog::open_with_ledger(&root).unwrap();
        let result = perform_backup_single_with_progress(
            &repo,
            base,
            BackupOptions {
                catalog: Some(&catalog),
                ..Default::default()
            },
            None,
            state,
            &|_| Ok(()),
            |_, _, _, _, _| {},
        );
        assert!(result.success, "{}", result.message);
        catalog.commit().unwrap();
        (repo, result)
    };
    let (repo, first) = run(&mut state);
    assert!(first.bundle_created);
    let (worktree, history) = output_paths(&repo, &root, state.get(&repo.id)).unwrap();
    assert!(history.is_file());
    assert!(run(&mut state).1.skipped);
    let stamp = FileTime::from_unix_time(1_700_000_000, 123_456_700);
    for bytes in [b"dirty-one", b"dirty-two"] {
        fs::write(&tracked, bytes).unwrap();
        set_file_mtime(&tracked, stamp).unwrap();
        let (_, result) = run(&mut state);
        assert_eq!(result.source_files_copied, 1);
        assert!(!result.bundle_created);
        assert_eq!(fs::read(worktree.join("saved")).unwrap(), bytes);
    }
    git(&["add", "saved"]);
    let staged = repo_observation(&source, &worktree, &[], None, true).unwrap();
    assert!(matches!(
        staged.tree[Path::new("saved")],
        Entry::File {
            git_dirty: true,
            ..
        }
    ));
}
