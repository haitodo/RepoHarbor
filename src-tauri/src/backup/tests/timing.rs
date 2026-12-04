use super::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

// Exercise the additive backup's actual file selection and comparison policy. Do not
// call backup_custom_target here: differences must only be counted on a live backup.
#[cfg(windows)]
#[test]
#[ignore = "read-only timing of preexisting targets named in REPOHARBOR_MEASURE_TARGETS"]
fn time_existing_folder_comparisons() {
    let names = std::env::var("REPOHARBOR_MEASURE_TARGETS").unwrap();
    let config = PathBuf::from(std::env::var_os("APPDATA").unwrap())
        .join("com.mogfc.repoharbor/config.json");
    let cfg: crate::models::AppConfig = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
    assert!(!cfg.compare_file_contents);
    // A temporary catalog outside the backup allows two separate test processes
    // to measure a restart without writing to any of the user's backup files.
    let load = Instant::now();
    let catalog = std::env::var_os("REPOHARBOR_MEASURE_CATALOG").map(|p| {
        crate::catalog::Catalog::load(Path::new(&cfg.backup_destination), p.into()).unwrap()
    });
    eprintln!("open catalog: {:?}", load.elapsed());
    let targets: Vec<_> = names
        .split(',')
        .map(|name| {
            cfg.custom_targets
                .iter()
                .find(|t| t.name == name && t.is_directory && !t.sync_deletions)
                .unwrap()
        })
        .collect();
    for round in 0..6 {
        for target in &targets {
            let dest = resolve_custom_target_dest_root(target, &cfg.backup_destination).unwrap();
            assert!(dest.is_dir());
            let mut listing = DestinationFiles::default();
            let (mut files, mut changes) = (0, 0);
            BODY_COMPARISONS.set(0);
            crate::catalog::DESTINATION_READS.set(0);
            crate::content_cache::SOURCE_READS.set(0);
            let start = Instant::now();
            visit_custom_files(
                target,
                &dest,
                &cfg.custom_exclude_patterns,
                |src, dest, meta| {
                    if meta.is_dir() {
                        changes += usize::from(!dest.is_dir());
                    } else {
                        files += 1;
                        changes += usize::from(listing.needs_copy(
                            src,
                            meta,
                            dest,
                            ContentCheck::AmbiguousTimestamps.managed(catalog.as_ref(), false),
                            true,
                        ));
                        if round == 0 && files % 250 == 0 {
                            eprintln!("{} {files} files in {:?}", target.name, start.elapsed());
                        }
                    }
                    Ok(false)
                },
            )
            .unwrap();
            if let Some(catalog) = &catalog {
                catalog.commit().unwrap();
            }
            eprintln!(
                "source_hash_reads={} destination_hash_reads={}",
                crate::content_cache::SOURCE_READS.get(),
                crate::catalog::DESTINATION_READS.get()
            );
            eprintln!("{} round={round} files={files} differences={changes} content_comparisons={} time={:?}",
                target.name, BODY_COMPARISONS.get(), start.elapsed());
        }
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires a local NTFS volume with an active change journal"]
fn time_ntfs_unchanged_folder() {
    measure_ntfs_unchanged_folder(None);
}

#[cfg(windows)]
#[test]
#[ignore = "set REPOHARBOR_UNJOURNALED_DIR for the unjournaled backup volume"]
fn time_ntfs_mixed_volumes() {
    let base = std::env::var_os("REPOHARBOR_UNJOURNALED_DIR").unwrap();
    measure_ntfs_unchanged_folder(Some(Path::new(&base)));
}

#[cfg(windows)]
fn measure_ntfs_unchanged_folder(unjournaled: Option<&Path>) {
    const COUNT: usize = 32768;
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let other = unjournaled.map(|p| tempfile::tempdir_in(p).unwrap());
    let dest = other.as_ref().unwrap_or(&temp).path().join("backup");
    fs::create_dir(&dest).unwrap();
    let t = FileTime::from_unix_time(1_700_000_000, 123_456_700);
    for group in 0..128 {
        let dir = source.join(group.to_string());
        fs::create_dir_all(&dir).unwrap();
        for n in 0..COUNT / 128 {
            let file = dir.join(n.to_string());
            fs::write(&file, [42; 1024]).unwrap();
            set_file_mtime(file, t).unwrap();
        }
    }
    let mut target = custom_folder(&source);
    target.sync_deletions = true;
    let dir = temp.path().join("cache");
    let cache = crate::journal::Cache::new(dir.clone());
    let run = |target: &mut CustomBackupTarget, journal: Option<&crate::journal::Cache>| {
        let start = Instant::now();
        let result = backup_custom_target(
            target,
            dest.to_str().unwrap(),
            BackupOptions {
                journal,
                ..Default::default()
            },
            &|_| Ok(()),
            |_, _, _, _, _| {},
        );
        let elapsed = start.elapsed();
        assert!(result.success, "{}", result.message);
        (result, elapsed)
    };
    assert_eq!(run(&mut target, None).0.source_files_copied, COUNT);
    let (seed, setup) = run(&mut target, Some(&cache));
    assert!(seed.skipped);
    eprintln!("initial inventory and verification: {setup:?}");
    if unjournaled.is_some() {
        let pair = custom_journal(
            &target,
            &resolve_custom_target_dest_root(&target, dest.to_str().unwrap()).unwrap(),
            BackupOptions {
                journal: Some(&cache),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            pair.source.is_some() && pair.destination.is_none() && pair.tracked_sides_unchanged()
        );
    }
    // Exercise restart separately from repeated runs with an in-memory inventory.
    let mut reopen_times = Vec::new();
    for _ in 0..5 {
        let restarted = crate::journal::Cache::new(dir.clone());
        let (cold, elapsed) = run(&mut target, Some(&restarted));
        assert!(
            cold.message.contains("NTFS") == unjournaled.is_none(),
            "journal fast path unavailable: {}",
            cold.message
        );
        assert_eq!(
            (
                cold.source_files_copied,
                cold.files_skipped,
                cold.bytes_transferred
            ),
            (0, COUNT, 0)
        );
        reopen_times.push(elapsed);
    }
    reopen_times.sort();
    eprintln!(
        "first run after reopening cache {reopen_times:?}; median {:?}",
        reopen_times[2]
    );
    let mut full = Vec::new();
    let mut tracked = Vec::new();
    for round in 0..9 {
        for enabled in [round % 2 == 0, round % 2 != 0] {
            let (result, elapsed) = run(&mut target, enabled.then_some(&cache));
            assert!(
                result.skipped && result.files_skipped == COUNT && result.bytes_transferred == 0
            );
            assert_eq!(
                result.message.contains("NTFS"),
                enabled && unjournaled.is_none()
            );
            (if enabled { &mut tracked } else { &mut full }).push(elapsed);
        }
    }
    full.sort();
    tracked.sort();
    eprintln!(
        "{COUNT} files, full {full:?}, journal {tracked:?}; medians {:?} and {:?}",
        full[4], tracked[4]
    );
}

// Optional reference: run rclone rcd on loopback with user "bench", then provide
// REPOHARBOR_BENCH_RCLONE_PORT and REPOHARBOR_BENCH_RCLONE_PASSWORD to the test.
// job/status measures the operation inside the already-running rclone process.
fn time_rclone(source: &Path, dest: &Path, port: u16) -> Duration {
    let password = std::env::var("REPOHARBOR_BENCH_RCLONE_PASSWORD").unwrap();
    tauri::async_runtime::block_on(async {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let call = |method: &str, body: Value| {
            client
                .post(format!("http://127.0.0.1:{port}/{method}"))
                .basic_auth("bench", Some(&password))
                .json(&body)
                .send()
        };
        let job: Value = call(
            "sync/sync",
            json!({
                "srcFs": source, "dstFs": dest, "createEmptySrcDirs": true, "_async": true,
            }),
        )
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let status: Value = call("job/status", json!({"jobid": job["jobid"]}))
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            if status["finished"] == true {
                assert_eq!(status["success"], true, "{status}");
                return Duration::from_secs_f64(status["duration"].as_f64().unwrap());
            }
            assert!(Instant::now() < deadline, "rclone benchmark timed out");
            std::thread::sleep(Duration::from_millis(50));
        }
    })
}

#[test]
#[ignore = "local backup workload timing, optionally compared with rclone"]
fn time_folder_sync_workloads() {
    const COUNT: usize = 4096;
    const CHANGED: usize = 41;
    let rclone_port = std::env::var("REPOHARBOR_BENCH_RCLONE_PORT")
        .ok()
        .map(|v| v.parse::<u16>().unwrap());
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let path = |i: usize| PathBuf::from(format!("{:02}/{i:04}.bin", i % 64));
    let original = vec![0x5a; 16 * 1024];
    let changed = vec![0xa5; original.len()];
    let mtime = |seconds| FileTime::from_unix_time(seconds, 123_456_700);
    for i in 0..COUNT {
        let file = source.join(path(i));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, &original).unwrap();
        set_file_mtime(&file, mtime(1_700_000_000)).unwrap();
    }
    for trial in 0..3 {
        let trial_dir = tempfile::tempdir_in(temp.path()).unwrap();
        let base = trial_dir.path().to_str().unwrap();
        let mut target = custom_folder(&source);
        target.sync_deletions = true;
        let destination = resolve_custom_target_dest_root(&target, base).unwrap();
        let reference = trial_dir.path().join("rclone");
        for (stage, copies) in [
            ("initial", COUNT),
            ("incremental", CHANGED),
            ("unchanged", 0),
        ] {
            if stage == "incremental" {
                for i in 0..CHANGED {
                    let file = source.join(path(i));
                    fs::write(&file, &changed).unwrap();
                    set_file_mtime(&file, mtime(1_700_000_010)).unwrap();
                }
            }
            for reference_run in [trial % 2 == 1, trial % 2 == 0] {
                let (engine, output, time) = if reference_run {
                    let Some(port) = rclone_port else { continue };
                    ("rclone", &reference, time_rclone(&source, &reference, port))
                } else {
                    let start = Instant::now();
                    let result = perform_backup_custom_target_with_progress(
                        &mut target,
                        base,
                        &[],
                        |_, _, _, _, _| {},
                    );
                    let elapsed = start.elapsed();
                    assert!(result.success, "{}", result.message);
                    assert_eq!(result.source_files_copied, copies);
                    ("RepoHarbor", &destination, elapsed)
                };
                eprintln!(
                    "{engine} trial={} {stage} {:.3} ms",
                    trial + 1,
                    time.as_secs_f64() * 1000.0
                );
                for i in 0..COUNT {
                    let expected = if stage != "initial" && i < CHANGED {
                        &changed
                    } else {
                        &original
                    };
                    assert_eq!(fs::read(output.join(path(i))).unwrap(), *expected);
                }
            }
        }
        for i in 0..CHANGED {
            let file = source.join(path(i));
            fs::write(&file, &original).unwrap();
            set_file_mtime(&file, mtime(1_700_000_000)).unwrap();
        }
    }
}
