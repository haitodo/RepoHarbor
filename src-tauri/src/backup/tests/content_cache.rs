use super::*;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::System::Memory::*;

// These regression cases require a local filesystem that grants read/handle oplocks.
#[test]
fn reuse_equal_files_and_recheck_writes_replacements_and_strict_mode() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    // Optional separate volume for validating exFAT behavior in disposable files.
    let external = std::env::var_os("REPOHARBOR_TEST_BACKUP_VOLUME")
        .map(|base| tempfile::tempdir_in(base).unwrap());
    let base = external.as_ref().unwrap_or(&root).path().join("backup");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&base).unwrap();
    let base = base.to_str().unwrap();
    let mut target = custom_folder(&src);
    target.sync_deletions = false;
    let dst = resolve_custom_target_dest_root(&target, base).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let input = src.join("file");
    let output = dst.join("file");
    let stamp = FileTime::from_unix_time(1_700_000_000, 0);
    let edit = |path: &Path, bytes: &[u8]| {
        fs::write(path, bytes).unwrap();
        set_file_mtime(path, stamp).unwrap();
    };
    edit(&input, b"one");
    edit(&output, b"one");
    let run = |t: &mut CustomBackupTarget, strict| {
        BODY_COMPARISONS.set(0);
        let result = backup_custom_target(
            t,
            base,
            BackupOptions {
                compare_contents: strict,
                ..Default::default()
            },
            &|_| Ok(()),
            |_, _, _, _, _| {},
        );
        assert!(result.success, "{}", result.message);
        (result.source_files_copied, BODY_COMPARISONS.get())
    };
    assert_eq!(run(&mut target, false), (0, 1));
    assert_eq!(run(&mut target, false), (0, 0));
    assert_eq!(run(&mut target, true), (0, 1));
    let link = root.path().join("outside");
    fs::hard_link(&input, &link).unwrap();
    edit(&link, b"two");
    assert!(!contents_match(&input, &output, ContentCheck::AmbiguousTimestamps).unwrap());
    // Refresh this directory entry as well: NTFS can report stale timestamps
    // from directory enumeration after a write through its other hard link.
    set_file_mtime(&input, stamp).unwrap();
    assert_eq!(run(&mut target, false).0, 1);
    assert_eq!(fs::read(&output).unwrap(), b"two");
    assert_eq!(run(&mut target, false), (0, 1));
    // Normal writers, including those requesting exclusive access, can open the file.
    let mut writer = fs::OpenOptions::new()
        .write(true)
        .share_mode(0)
        .open(&output)
        .unwrap();
    writer.write_all(b"bad").unwrap();
    drop(writer);
    set_file_mtime(&output, stamp).unwrap();
    assert_eq!(run(&mut target, false), (1, 1));
    assert_eq!(run(&mut target, false), (0, 1));
    fs::rename(&dst, dst.with_file_name("old")).unwrap();
    fs::create_dir(&dst).unwrap();
    edit(&output, b"bad");
    assert_eq!(run(&mut target, false), (1, 1));
    assert_eq!(fs::read(&output).unwrap(), b"two");
    assert_eq!(run(&mut target, false), (0, 1));
    fs::remove_file(&output).unwrap();
    edit(&output, b"bad");
    assert_eq!(run(&mut target, false), (1, 1));
}

#[test]
fn writable_mapping_invalidates_and_prevents_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source");
    let dst = dir.path().join("saved");
    fs::write(&src, b"abc").unwrap();
    fs::write(&dst, b"abc").unwrap();
    let compare = || contents_match(&src, &dst, ContentCheck::AmbiguousTimestamps).unwrap();
    assert!(compare());
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&dst)
        .unwrap();
    let raw = unsafe {
        CreateFileMappingW(
            file.as_raw_handle(),
            std::ptr::null(),
            PAGE_READWRITE,
            0,
            0,
            std::ptr::null(),
        )
    };
    assert!(!raw.is_null());
    let mapping = unsafe { OwnedHandle::from_raw_handle(raw) };
    let view = unsafe { MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_WRITE, 0, 0, 3) };
    assert!(!view.Value.is_null());
    drop(file);
    assert!(compare());
    BODY_COMPARISONS.set(0);
    assert!(compare());
    assert_eq!(BODY_COMPARISONS.get(), 1);
    unsafe { view.Value.cast::<u8>().write(b'x') };
    assert!(!compare());
    assert_ne!(unsafe { UnmapViewOfFile(view) }, 0);
}
