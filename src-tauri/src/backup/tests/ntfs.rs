use super::*;

#[test]
#[ignore = "requires a readable, active NTFS journal and git"]
fn ntfs_repairs_a_clean_git_worktree_backup() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("src");
    let dest = temp.path().join("backup");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(src.join("file"), b"one").unwrap();
    fs::write(src.join(".gitignore"), b"ignored\n").unwrap();
    fs::write(src.join("ignored"), b"skip").unwrap();
    for args in [&["init"][..], &["add", "."], &["commit", "-qm", "initial"]] {
        git_output(
            create_silent_command("git")
                .current_dir(&src)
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
    }
    let cache = crate::journal::Cache::new(temp.path().join("cache"));
    let mut state = BackupStateMap::new();
    let base = dest.to_str().unwrap();
    let repo = crate::matcher::match_repositories(
        &[],
        &[inspect_git_repository(&src).unwrap()],
        &state,
        Some(base),
    )
    .pop()
    .unwrap();
    let run = |state: &mut BackupStateMap| {
        let result = perform_backup_single_with_progress(
            &repo,
            base,
            BackupOptions {
                journal: Some(&cache),
                ..Default::default()
            },
            None,
            state,
            &|_| Ok(()),
            |_, _, _, _, _| {},
        );
        assert!(result.success, "{}", result.message);
        result
    };
    assert_eq!(run(&mut state).source_files_copied, 2);
    assert!(run(&mut state).skipped);
    let (worktree, bundle) = output_paths(&repo, &dest, state.get(&repo.id)).unwrap();
    assert_eq!(
        git_journal(&cache, &src, &worktree, &[], &[], true)
            .unwrap()
            .unchanged(),
        Some(2)
    );
    let saved = worktree.join("file");
    let timestamp = FileTime::from_last_modification_time(&saved.metadata().unwrap());
    fs::write(&saved, b"bad").unwrap();
    set_file_mtime(&saved, timestamp).unwrap();
    assert_eq!(run(&mut state).source_files_copied, 1);
    assert_eq!(fs::read(saved).unwrap(), b"one");
    assert!(!worktree.join("ignored").exists());
    assert!(bundle.is_file());
}

#[test]
#[ignore = "set REPOHARBOR_UNJOURNALED_DIR to a writable directory without a readable journal"]
fn ntfs_tracks_either_side_with_an_unjournaled_volume() {
    let enabled = tempfile::tempdir().unwrap();
    let disabled =
        tempfile::tempdir_in(std::env::var_os("REPOHARBOR_UNJOURNALED_DIR").unwrap()).unwrap();
    let cache = crate::journal::Cache::new(enabled.path().join("cache"));
    for (source_on_ntfs, source_root, backup_root) in [
        (true, enabled.path(), disabled.path()),
        (false, disabled.path(), enabled.path()),
    ] {
        let source = source_root.join("src");
        fs::create_dir(&source).unwrap();
        let file = source.join("doc");
        let timestamp = FileTime::from_unix_time(1_700_000_000, 123_456_700);
        fs::write(&file, b"one").unwrap();
        set_file_mtime(&file, timestamp).unwrap();
        let mut target = custom_folder(&source);
        target.sync_deletions = true;
        let base = backup_root.to_str().unwrap();
        let destination = resolve_custom_target_dest_root(&target, base).unwrap();
        let options = BackupOptions {
            journal: Some(&cache),
            ..Default::default()
        };
        let run = |t: &mut CustomBackupTarget| {
            let r = backup_custom_target(t, base, options, &|_| Ok(()), |_, _, _, _, _| {});
            assert!(r.success, "{}", r.message);
            r
        };
        assert_eq!(run(&mut target).source_files_copied, 1);
        assert!(run(&mut target).skipped);
        let pair = custom_journal(&target, &destination, options).unwrap();
        assert_eq!(pair.source.is_some(), source_on_ntfs);
        assert_eq!(pair.destination.is_some(), !source_on_ntfs);
        assert!(pair.unchanged().is_none());
        assert!(!pair.verify(Path::new("doc")));
        let saved = destination.join("doc");
        let edited = if source_on_ntfs { &file } else { &saved };
        fs::write(edited, b"new").unwrap();
        set_file_mtime(edited, timestamp).unwrap();
        assert_eq!(run(&mut target).source_files_copied, 1);
        assert_eq!(fs::read(saved).unwrap(), fs::read(file).unwrap());
    }
}

#[test]
#[ignore = "requires a readable, active NTFS journal"]
fn ntfs_tracks_both_sides_through_folder_backup() {
    for mirror in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir_all(source.join("sub")).unwrap();
        fs::create_dir(&base).unwrap();
        let base = base.to_str().unwrap();
        let file = source.join("sub/doc");
        let timestamp = FileTime::from_unix_time(1_700_000_000, 123_456_700);
        let edit = |path: &Path, bytes: &[u8]| {
            fs::write(path, bytes).unwrap();
            set_file_mtime(path, timestamp).unwrap();
        };
        edit(&file, b"one");
        let external_link = temp.path().join("link");
        fs::hard_link(&file, &external_link).unwrap();
        let mut target = custom_folder(&source);
        target.sync_deletions = mirror;
        let dest = resolve_custom_target_dest_root(&target, base).unwrap();
        let saved = dest.join("sub/doc");
        let cache = crate::journal::Cache::new(temp.path().join("cache"));
        let run = |target: &mut CustomBackupTarget, compare_contents: bool| {
            let result = backup_custom_target(
                target,
                base,
                BackupOptions {
                    journal: Some(&cache),
                    compare_contents,
                    ..Default::default()
                },
                &|_| Ok(()),
                |_, _, _, _, _| {},
            );
            assert!(result.success, "{}", result.message);
            result
        };
        let needed = |target: &CustomBackupTarget| {
            custom_target_needs_backup(
                target,
                base,
                BackupOptions {
                    journal: Some(&cache),
                    ..Default::default()
                },
            )
        };

        assert_eq!(run(&mut target, false).source_files_copied, 1);
        assert!(run(&mut target, false).skipped);
        assert!(run(&mut target, false).message.contains("NTFS"));
        assert!(!needed(&target));

        edit(&external_link, b"two");
        assert!(needed(&target));
        assert_eq!(run(&mut target, false).source_files_copied, 1);
        assert_eq!(fs::read(&saved).unwrap(), b"two");
        assert!(run(&mut target, false).skipped);
        edit(&saved, b"bad");
        assert!(needed(&target));
        assert_eq!(run(&mut target, false).source_files_copied, 1);
        assert_eq!(fs::read(&saved).unwrap(), b"two");
        assert!(run(&mut target, false).skipped);

        fs::rename(source.join("sub"), source.join("moved")).unwrap();
        assert!(needed(&target));
        assert_eq!(run(&mut target, false).source_files_copied, 1);
        assert_eq!(fs::read(dest.join("moved/doc")).unwrap(), b"two");
        assert_eq!(saved.exists(), !mirror);

        fs::remove_file(dest.join("moved/doc")).unwrap();
        assert!(needed(&target));
        assert_eq!(run(&mut target, false).source_files_copied, 1);
        assert!(run(&mut target, false).skipped);
        assert!(!run(&mut target, true).message.contains("NTFS"));

        target.custom_excludes.push("moved/doc".into());
        assert_eq!(needed(&target), mirror);
        let result = run(&mut target, false);
        assert_eq!(result.retired_entries, usize::from(mirror));
        assert_eq!(dest.join("moved/doc").exists(), !mirror);
    }
}

#[test]
#[ignore = "requires a readable, active NTFS journal"]
fn ntfs_and_catalog_skip_destination_reads_until_strict_mode() {
    use crate::catalog::{Catalog, DESTINATION_READS};

    for mirror in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("backup");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&base).unwrap();
        let stamp = FileTime::from_unix_time(1_700_000_000, 0);
        let write = |path: &Path, bytes: &[u8]| {
            fs::write(path, bytes).unwrap();
            set_file_mtime(path, stamp).unwrap();
        };
        fs::create_dir(source.join("unchanged")).unwrap();
        let keep = source.join("unchanged/keep");
        let edit = source.join("edit");
        write(&keep, b"stay");
        write(&edit, b"one!");

        let mut target = custom_folder(&source);
        target.sync_deletions = mirror;
        let base_str = base.to_str().unwrap();
        let dest = resolve_custom_target_dest_root(&target, base_str).unwrap();
        let cache = crate::journal::Cache::new(temp.path().join("cache"));

        let run = |t: &mut CustomBackupTarget, strict: bool| {
            let _lock = crate::state::lock_repository_destination(&base).unwrap();
            let catalog = Catalog::open(&base).unwrap();
            DESTINATION_READS.set(0);
            let res = backup_custom_target(
                t,
                base_str,
                BackupOptions {
                    journal: Some(&cache),
                    catalog: Some(&catalog),
                    compare_contents: strict,
                    ..Default::default()
                },
                &|_| Ok(()),
                |_, _, _, _, _| {},
            );
            assert!(res.success, "{}", res.message);
            catalog.commit().unwrap();
            (res.source_files_copied, DESTINATION_READS.get())
        };

        assert_eq!(run(&mut target, false).0, 2);
        let saved_count = |target: &CustomBackupTarget| {
            let restarted = crate::journal::Cache::new(temp.path().join("cache"));
            custom_journal(
                target,
                &dest,
                BackupOptions {
                    journal: Some(&restarted),
                    ..Default::default()
                },
            )
            .and_then(|pair| pair.unchanged())
        };
        assert_eq!(saved_count(&target), Some(2));
        assert_eq!(run(&mut target, false), (0, 0));

        // Source-side same-size/same-time edit must use the catalog without reading destination,
        // and the follow-up run after copying must also avoid destination reads.
        write(&edit, b"two!");
        assert_eq!(run(&mut target, false), (1, 0));
        assert_eq!(fs::read(dest.join("edit")).unwrap(), b"two!");
        assert_eq!(saved_count(&target), Some(2));
        assert_eq!(run(&mut target, false), (0, 0));

        // Strict mode bypasses the catalog and repairs destination corruption.
        write(&dest.join("unchanged/keep"), b"bad!");
        let (copied, dest_reads) = run(&mut target, true);
        assert_eq!(copied, 1);
        assert!(dest_reads >= 1);
        assert_eq!(fs::read(dest.join("unchanged/keep")).unwrap(), b"stay");

        fs::create_dir_all(source.join("new/empty")).unwrap();
        fs::rename(&edit, source.join("new/renamed")).unwrap();
        assert_eq!(run(&mut target, false).0, 1);
        assert!(dest.join("new/empty").is_dir());
        assert_eq!(fs::read(dest.join("new/renamed")).unwrap(), b"two!");
        assert_eq!(dest.join("edit").exists(), !mirror);
    }
}

#[test]
#[ignore = "requires a readable, active NTFS journal"]
fn ntfs_managed_publication_keeps_source_edits_made_after_staging_pending() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let root = temp.path().join("backup");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&root).unwrap();
    let file = source.join("file");
    let stamp = FileTime::from_unix_time(1_700_000_000, 0);
    fs::write(&file, b"one").unwrap();
    set_file_mtime(&file, stamp).unwrap();
    let cache_dir = temp.path().join("cache");
    let mut target = custom_folder(&source);
    target.sync_deletions = false;
    let base = root.to_str().unwrap();
    let dest = resolve_custom_target_dest_root(&target, base).unwrap();
    let _lock = crate::state::lock_repository_destination(&root).unwrap();
    let catalog = crate::catalog::Catalog::open(&root).unwrap();
    for first in [true, false] {
        let cache = crate::journal::Cache::new(cache_dir.clone());
        let mut edited = false;
        let res = backup_custom_target(
            &mut target,
            base,
            BackupOptions {
                catalog: Some(&catalog),
                journal: Some(&cache),
                ..Default::default()
            },
            &|_| Ok(()),
            |_, _, _, copied, _| {
                if first && copied == 1 && !edited {
                    fs::write(&file, b"two").unwrap();
                    set_file_mtime(&file, stamp).unwrap();
                    edited = true;
                }
            },
        );
        assert!(res.success, "{}", res.message);
        assert_eq!(res.source_files_copied, 1);
        assert_eq!(edited, first);
        assert_eq!(
            fs::read(dest.join("file")).unwrap(),
            if first { b"one" } else { b"two" }
        );
        catalog.commit().unwrap();
    }
}
