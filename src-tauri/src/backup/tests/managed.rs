use super::*;
use crate::catalog::{Catalog, DESTINATION_READS};

fn write_at_fixed_time(path: &Path, data: &[u8]) {
    fs::write(path, data).unwrap();
    set_file_mtime(path, FileTime::from_unix_time(1_700_000_000, 0)).unwrap();
}

#[test]
fn first_managed_additive_backup_cannot_replace_a_folder_that_appears_before_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("backup");
    let source = tmp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("doc"), b"source").unwrap();
    let mut target = custom_folder(&source);
    target.sync_deletions = false;
    let custom = root.join("Files");
    fs::create_dir(&custom).unwrap();
    target.custom_destination = Some(custom.display().to_string());
    let base = root.to_str().unwrap();
    let dest = resolve_custom_target_dest_root(&target, base).unwrap();
    let _guard = crate::state::lock_repository_destination(&root).unwrap();
    let catalog = Catalog::open(&root).unwrap();
    let options = BackupOptions {
        catalog: Some(&catalog),
        ..Default::default()
    };
    let confirm = |_| panic!("additive backup requested deletion confirmation");
    let interrupted =
        backup_custom_target(&mut target, base, options, &confirm, |step, _, _, _, _| {
            if step == sync::RECHECKING {
                fs::create_dir_all(&dest).unwrap();
                fs::write(dest.join("keep"), b"existing").unwrap();
            }
        });
    assert!(!interrupted.success);
    assert_eq!(interrupted.source_files_copied, 0);
    assert!(!dest.join("doc").exists());
    assert!(!dest.join("empty").exists());
    assert_eq!(fs::read(dest.join("keep")).unwrap(), b"existing");
    let retry = backup_custom_target(&mut target, base, options, &confirm, |_, _, _, _, _| {});
    assert!(retry.success, "{}", retry.message);
    assert_eq!(retry.source_files_copied, 1);
    assert_eq!(retry.retired_entries, 0);
    assert!(target.sync_scope.is_none());
    assert_eq!(fs::read(dest.join("doc")).unwrap(), b"source");
    assert!(dest.join("empty").is_dir());
    assert_eq!(fs::read(dest.join("keep")).unwrap(), b"existing");
}

fn run(target: &mut CustomBackupTarget, root: &Path, strict: bool) -> (usize, usize) {
    let _lock = crate::state::lock_repository_destination(root).unwrap();
    let catalog = Catalog::open(root).unwrap();
    DESTINATION_READS.set(0);
    let result = backup_custom_target(
        target,
        root.to_str().unwrap(),
        BackupOptions {
            catalog: Some(&catalog),
            compare_contents: strict,
            ..Default::default()
        },
        &|_| Ok(()),
        |_, _, _, _, _| {},
    );
    assert!(result.success, "{}", result.message);
    catalog.commit().unwrap();
    (result.source_files_copied, DESTINATION_READS.get())
}

#[test]
fn shared_root_catalog_follows_outputs_and_detects_preserved_source_times() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("backup");
    let source = tmp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&source).unwrap();
    let input = source.join("one");
    write_at_fixed_time(&input, b"one");
    for (group, mirror) in [(false, false), (false, true), (true, false)] {
        let mut target = custom_folder(&source);
        target.name = format!("target-{group}-{mirror}");
        target.sync_deletions = mirror;
        if group {
            target.is_directory = false;
            target.path = input.to_str().unwrap().into();
            target.source_paths = vec![target.path.clone()];
            target.source_names = vec!["renamed".into()];
            target.custom_destination = Some(root.join("Files").to_str().unwrap().into());
        }
        write_at_fixed_time(&input, b"one");
        assert_eq!(run(&mut target, &root, false).0, 1);
        assert_eq!(run(&mut target, &root, false), (0, 0));
        write_at_fixed_time(&input, b"two");
        assert_eq!(run(&mut target, &root, false), (1, 0));
        let output = resolve_custom_target_dest_root(&target, root.to_str().unwrap())
            .unwrap()
            .join(if group { "renamed" } else { "one" });
        assert_eq!(fs::read(&output).unwrap(), b"two");
        write_at_fixed_time(&output, b"bad");
        assert_eq!(run(&mut target, &root, false).0, 1);
        write_at_fixed_time(&output, b"bad");
        assert_eq!(run(&mut target, &root, true), (1, 1));
        fs::remove_file(&output).unwrap();
        assert_eq!(run(&mut target, &root, false).0, 1);
    }
    let outside = tmp.path().join("backup-other");
    fs::create_dir(&outside).unwrap();
    let mut target = custom_folder(&source);
    target.custom_destination = Some(outside.to_str().unwrap().into());
    assert_eq!(run(&mut target, &root, false).0, 1);
    let output = outside.join(&target.name).join("one");
    write_at_fixed_time(&output, b"bad");
    assert_eq!(run(&mut target, &root, false).0, 1);
    assert_eq!(fs::read(output).unwrap(), b"two");
}

#[test]
fn invalidating_a_folder_keeps_neighboring_catalog_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("backup");
    let source = tmp.path().join("source");
    write_at_fixed_time(&source, b"abc");
    let subtree = root.join("Files/docs");
    let child = subtree.join("nested/file");
    let sibling = root.join("Files/docs-old/file");
    for path in [&child, &sibling] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_at_fixed_time(path, b"abc");
    }
    let catalog = Catalog::open(&root).unwrap();
    assert_eq!(catalog.equal(&source, &child, false).unwrap(), Some(true));
    assert_eq!(catalog.equal(&source, &sibling, false).unwrap(), Some(true));
    catalog.commit().unwrap();
    catalog.before_write(&subtree, true).unwrap();
    catalog.commit().unwrap();
    let catalog = Catalog::open(&root).unwrap();
    DESTINATION_READS.set(0);
    assert_eq!(catalog.equal(&source, &sibling, false).unwrap(), Some(true));
    assert_eq!(DESTINATION_READS.get(), 0);
    assert_eq!(catalog.equal(&source, &child, false).unwrap(), Some(true));
    assert_eq!(DESTINATION_READS.get(), 1);
}

#[test]
fn interrupted_replacement_and_unreadable_catalog_require_fresh_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("backup");
    fs::create_dir_all(dir.join("Files")).unwrap();
    let source = tmp.path().join("source");
    let dest = dir.join("Files/saved");
    write_at_fixed_time(&source, b"one");
    write_at_fixed_time(&dest, b"one");
    let manifest = tmp.path().join("catalog.json");
    let open = || Catalog::load(&dir, manifest.clone()).unwrap();
    {
        let catalog = open();
        assert_eq!(catalog.equal(&source, &dest, false).unwrap(), Some(true));
        catalog.commit().unwrap();
        catalog.before_write(&dest, false).unwrap();
        write_at_fixed_time(&dest, b"two");
        // A process exit here must not leave the old same-size/time digest available.
    }
    for corrupt in [false, true] {
        if corrupt {
            fs::write(&manifest, b"{truncated").unwrap();
        }
        let catalog = open();
        assert_eq!(catalog.equal(&source, &dest, false).unwrap(), Some(false));
        catalog.commit().unwrap();
    }
}

#[test]
fn git_repo_catalog_avoids_destination_reads_on_dirty_update_and_rechecks_on_strict() {
    use crate::matcher::{match_repositories, output_paths};

    for mirror in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("repo");
        let root = tmp.path().join("backup");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&root).unwrap();
        let git = |args: &[&str]| {
            let out = create_silent_command("git")
                .current_dir(&src)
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
        let stay = src.join("stay.txt");
        let edit = src.join("edit.txt");
        write_at_fixed_time(&stay, b"same");
        write_at_fixed_time(&edit, b"v001");
        git(&["add", "."]);
        git(&["commit", "-qm", "initial"]);

        let base = root.to_str().unwrap();
        let mut state = BackupStateMap::new();
        let run_repo = |state: &mut BackupStateMap, strict: bool| {
            let mut repo = match_repositories(
                &[],
                &[inspect_git_repository(&src).unwrap()],
                state,
                Some(base),
            )
            .pop()
            .unwrap();
            repo.sync_deletions = mirror;
            let _lock = crate::state::lock_repository_destination(&root).unwrap();
            let catalog = Catalog::open(&root).unwrap();
            DESTINATION_READS.set(0);
            let res = perform_backup_single_with_progress(
                &repo,
                base,
                BackupOptions {
                    catalog: Some(&catalog),
                    compare_contents: strict,
                    ..Default::default()
                },
                None,
                state,
                &|_| Ok(()),
                |_, _, _, _, _| {},
            );
            assert!(res.success, "{}", res.message);
            catalog.commit().unwrap();
            (repo, res.source_files_copied, DESTINATION_READS.get())
        };

        let (repo, copied, _) = run_repo(&mut state, false);
        assert_eq!(copied, 2);
        let (worktree, _) = output_paths(&repo, &root, state.get(&repo.id)).unwrap();
        // Second run with no edits skips destination reads.
        let (_, copied, dest_reads) = run_repo(&mut state, false);
        assert_eq!((copied, dest_reads), (0, 0));

        // Same-size, same-timestamp dirty edit on one file must be copied without reading destination.
        write_at_fixed_time(&edit, b"v002");
        let (_, copied, dest_reads) = run_repo(&mut state, false);
        assert_eq!(copied, 1);
        assert_eq!(dest_reads, 0);
        assert_eq!(fs::read(worktree.join("edit.txt")).unwrap(), b"v002");

        // Strict mode bypasses the catalog and repairs destination corruption.
        write_at_fixed_time(&worktree.join("stay.txt"), b"evil");
        let (_, copied, dest_reads) = run_repo(&mut state, true);
        assert_eq!(copied, 1);
        assert!(dest_reads >= 1);
        assert_eq!(fs::read(worktree.join("stay.txt")).unwrap(), b"same");
    }
}

#[test]
fn status_comparison_yields_to_a_waiting_backup() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    drop(crate::state::lock_repository_destination(root).unwrap());
    let status = Catalog::status(root).unwrap().unwrap();
    let path = root.join("sample");
    fs::write(&path, b"data").unwrap();
    let source = fs::File::open(&path).unwrap();
    let saved = fs::File::open(&path).unwrap();

    let backup_root = root.to_owned();
    let backup = std::thread::spawn(move || {
        let _lock = crate::state::lock_repository_destination(&backup_root).unwrap();
        assert!(Catalog::status(&backup_root).is_err());
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while crate::catalog::check_status(Some(&status)).is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "backup did not request the lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(Catalog::status(root).is_err());
    assert_eq!(
        compare_open_files(&source, &saved, Some(&status))
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    drop(status);
    backup.join().unwrap();
    let status = Catalog::status(root).unwrap().unwrap();
    assert!(compare_open_files(&source, &saved, Some(&status)).unwrap());
}

#[test]
fn status_catalog_locking_manifest_preservation_and_managed_file_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("backup");
    let source = tmp.path().join("source");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&source).unwrap();
    let src_a = source.join("a.txt");
    write_at_fixed_time(&src_a, b"alpha");

    let canonical_root = root.canonicalize().unwrap();
    let dest_a = root.join("Files").join("Case.txt");
    fs::create_dir_all(dest_a.parent().unwrap()).unwrap();
    write_at_fixed_time(&dest_a, b"alpha");

    {
        let _lock = crate::state::lock_repository_destination(&canonical_root).unwrap();
        // While an exclusive backup lock is held, status snapshot must bail out without blocking.
        assert!(Catalog::for_status(&root).is_none());
        let catalog = Catalog::open(&canonical_root).unwrap();
        assert_eq!(catalog.equal(&src_a, &dest_a, false).unwrap(), Some(true));
        catalog.commit().unwrap();
    }

    let manifest = root.join("Config").join("content-sha256-v1.json");
    assert!(manifest.is_file());

    // A status catalog snapshot must not keep holding the lock against a concurrent backup start.
    let status = Catalog::for_status(&root).expect("status catalog should load");
    DESTINATION_READS.set(0);
    assert_eq!(status.equal(&src_a, &dest_a, false).unwrap(), Some(true));
    assert_eq!(DESTINATION_READS.get(), 0);
    {
        let _lock = crate::state::lock_repository_destination(&canonical_root).unwrap();
        let catalog = Catalog::open(&canonical_root).unwrap();

        // Writing an unrelated untracked file must not delete the published catalog.
        let untracked = root.join("Files").join("brand-new.txt");
        catalog.before_write(&untracked, false).unwrap();
        assert!(manifest.is_file());

        // Managed files and their parent Config directory (subtree) must be protected.
        assert!(catalog.before_write(&manifest, false).is_err());
        let state_file = crate::state::backup_state_path(&root);
        fs::write(&state_file, b"{}").unwrap();
        let mut target = custom_folder(&src_a);
        target.is_directory = false;
        target.custom_destination = Some(root.join("Config").display().to_string());
        target.source_names = vec!["backup_state.json".into()];
        let result = backup_custom_target(
            &mut target,
            root.to_str().unwrap(),
            BackupOptions {
                catalog: Some(&catalog),
                ..Default::default()
            },
            &|_| Ok(()),
            |_, _, _, _, _| {},
        );
        assert!(!result.success);
        assert_eq!(fs::read(state_file).unwrap(), b"{}");
        assert!(catalog
            .before_write(&root.join("Config").join("repository-backup.lock"), false)
            .is_err());
        assert!(catalog.before_write(&root.join("Config"), true).is_err());
        #[cfg(windows)]
        {
            assert!(catalog
                .before_write(&root.join("config").join("CONTENT-SHA256-V1.JSON"), false)
                .is_err());
            // Case-insensitive invalidation on Windows must remove the prior record.
            catalog
                .before_write(&root.join("Files").join("case.txt"), false)
                .unwrap();
            assert!(!manifest.exists());
            write_at_fixed_time(&dest_a, b"omega");
            assert_eq!(catalog.equal(&src_a, &dest_a, false).unwrap(), Some(false));
        }
        catalog.commit().unwrap();
    }
}
