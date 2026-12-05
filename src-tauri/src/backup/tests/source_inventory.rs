use super::*;

#[test]
fn ledger_source_walk_keeps_empty_directories_aliases_and_exclusions() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::create_dir_all(source.join("node_modules")).unwrap();
    let file = source.join("data.txt");
    fs::write(&file, b"data").unwrap();
    fs::write(source.join("skip.txt"), b"excluded").unwrap();
    // Even walking through this destination's parent would fail with NotADirectory.
    let destination = file.join("backup");
    let mut target = custom_folder(&source);
    target.custom_excludes = vec!["skip.txt".into()];
    let folder = custom_observation(&target, &destination, &[], None).unwrap();
    assert!(folder.token.is_none());
    assert_eq!(folder.tree.len(), 2);
    assert!(matches!(folder.tree[Path::new("empty")], Entry::Directory));
    assert!(matches!(
        folder.tree[Path::new("data.txt")],
        Entry::File { size: 4, .. }
    ));

    target.is_directory = false;
    target.source_paths = vec![file.display().to_string(); 2];
    target.source_names = vec!["first.txt".into(), "second.txt".into()];
    let selected = custom_observation(&target, &destination, &[], None).unwrap();
    assert_eq!(selected.tree.len(), 2);
    assert!(selected.tree[Path::new("first.txt")] == selected.tree[Path::new("second.txt")]);
    fs::remove_file(&file).unwrap();
    assert!(custom_observation(&target, &destination, &[], None).is_err());
}

#[cfg(windows)]
#[test]
#[ignore = "requires a readable, active NTFS journal"]
fn ledger_ntfs_source_detects_same_stamp_edit_and_maps_all_names() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    let file = source.join("doc");
    let stamp = FileTime::from_unix_time(1_700_000_000, 123_456_700);
    fs::write(&file, b"one").unwrap();
    set_file_mtime(&file, stamp).unwrap();
    let mut target = custom_folder(&source);
    target.is_directory = false;
    target.source_paths = vec![file.display().to_string(); 2];
    target.source_names = vec!["first".into(), "second".into()];
    let cache_path = temp.path().join("cache");
    let cache = crate::journal::Cache::new(cache_path.clone());
    let read = |cache: &crate::journal::Cache| {
        custom_observation(&target, &temp.path().join("offline"), &[], Some(cache)).unwrap()
    };
    let baseline = read(&cache).token.unwrap();
    assert_eq!(
        read(&crate::journal::Cache::new(cache_path))
            .token
            .as_deref(),
        Some(baseline.as_str())
    );
    fs::write(&file, b"two").unwrap();
    set_file_mtime(&file, stamp).unwrap();
    let changed = read(&cache);
    assert_ne!(changed.token.as_deref(), Some(baseline.as_str()));
    let (previous, paths) = changed.delta.unwrap();
    assert_eq!(previous, baseline);
    assert_eq!(
        paths,
        HashSet::from([PathBuf::from("first"), PathBuf::from("second")])
    );
}
