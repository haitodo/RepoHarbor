use super::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[test]
#[ignore = "creates two synthetic backup targets; run in release mode for timings"]
fn time_ledger_reopened_unchanged_targets() {
    use crate::catalog::Catalog;

    for files in [1394, 3966] {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let backup = temp.path().join("backup");
        let cache_dir = temp.path().join("journal-cache");
        fs::create_dir(&backup).unwrap();
        let time = FileTime::from_unix_time(1_700_000_000, 0);
        for n in 0..files {
            let group = source.join((n / 100).to_string());
            if n % 100 == 0 {
                fs::create_dir_all(&group).unwrap();
            }
            let path = group.join(format!("{n}.bin"));
            fs::write(&path, [42; 1024]).unwrap();
            set_file_mtime(path, time).unwrap();
        }
        let base = backup.to_str().unwrap();
        let mut target = custom_folder(&source);
        target.sync_deletions = false;
        let run = |target: &mut CustomBackupTarget| {
            let _lock = crate::state::lock_repository_destination(&backup).unwrap();
            let catalog = Catalog::open_with_ledger(&backup).unwrap();
            assert!(catalog.ledger().is_some());
            let journal = crate::journal::Cache::new(cache_dir.clone());
            let mut fast = false;
            let result = backup_custom_target(
                target,
                base,
                BackupOptions {
                    catalog: Some(&catalog),
                    journal: Some(&journal),
                    ..Default::default()
                },
                &|_| panic!("unexpected retirement confirmation"),
                |step, _, _, _, _| {
                    fast |= step == "台帳で差分確認済み";
                },
            );
            assert!(result.success, "{}", result.message);
            catalog.commit().unwrap();
            (result, fast)
        };
        assert_eq!(run(&mut target).0.source_files_copied, files);
        let mut statuses = Vec::new();
        let mut backups = Vec::new();
        for _ in 0..5 {
            BODY_COMPARISONS.set(0);
            crate::catalog::DESTINATION_READS.set(0);
            crate::content_cache::SOURCE_READS.set(0);
            let start = Instant::now();
            {
                let catalog = Catalog::status(&backup).unwrap().unwrap();
                assert!(catalog.ledger().is_some());
                let journal = crate::journal::Cache::new(cache_dir.clone());
                assert!(!custom_target_needs_backup(
                    &target,
                    base,
                    BackupOptions {
                        catalog: Some(&catalog),
                        journal: Some(&journal),
                        ..Default::default()
                    }
                ));
            }
            statuses.push(start.elapsed());
            let start = Instant::now();
            let (result, fast) = run(&mut target);
            backups.push(start.elapsed());
            assert!(fast && result.skipped, "{}", result.message);
            assert_eq!(result.files_skipped, files);
            assert_eq!(
                (result.source_files_copied, result.bytes_transferred),
                (0, 0)
            );
            assert_eq!(BODY_COMPARISONS.get(), 0);
            assert_eq!(crate::catalog::DESTINATION_READS.get(), 0);
            assert_eq!(crate::content_cache::SOURCE_READS.get(), 0);
        }
        statuses.sort_unstable();
        backups.sort_unstable();
        eprintln!("ledger {files} files × 1 KiB, 5 reopened sessions: status median {:?}, backup median {:?}; copied 0, copied bytes 0", statuses[2], backups[2]);
    }
}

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
#[ignore = "release benchmark: use REPOHARBOR_BENCH_CASE and REPOHARBOR_BENCH_MODE to select the workload"]
fn time_folder_sync_workloads() {
    time_backup_workload();
}

#[test]
#[ignore = "release benchmark: set REPOHARBOR_BENCH_WORKERS and REPOHARBOR_BENCH_BACKEND"]
fn time_copy_backend_workload() {
    use crate::copy_engine::{Backend, CopySettings, TEST_SETTINGS};
    let workers =
        std::env::var("REPOHARBOR_BENCH_WORKERS").map_or(4, |value| value.parse().unwrap());
    assert!(matches!(workers, 1 | 2 | 4 | 8 | 16));
    let name = std::env::var("REPOHARBOR_BENCH_BACKEND").unwrap_or_else(|_| "std".into());
    let backend = match name.as_str() {
        "std" => Backend::Standard,
        #[cfg(windows)]
        "copyfile2" => Backend::CopyFile2,
        #[cfg(windows)]
        "copyfileex" => Backend::CopyFileEx,
        #[cfg(windows)]
        "unbuffered" => Backend::CopyFileExUnbuffered,
        _ => panic!("unknown copy backend: {name}"),
    };
    eprintln!("workers={workers} backend={backend:?}");
    TEST_SETTINGS.set(Some(CopySettings {
        workers,
        backend,
        order: Default::default(),
    }));
    time_backup_workload();
    TEST_SETTINGS.set(None);
}

fn benchmark_temp(variable: &str) -> tempfile::TempDir {
    match std::env::var_os(variable) {
        Some(root) => tempfile::tempdir_in(root).unwrap(),
        None => tempfile::tempdir().unwrap(),
    }
}

#[test]
#[ignore = "release benchmark for all staging orders on the same small-file backup workload"]
fn time_small_file_orders() {
    use crate::copy_engine::{Backend, CopySettings, StageOrder, TEST_SETTINGS};
    use std::collections::BTreeMap;

    // Use the same fixture, storage and settings as the medium backup workload.
    const COUNT: usize = 4096;
    const SIZE: usize = 16 * 1024;
    const UPDATED: usize = COUNT.div_ceil(100);
    const TRIALS: usize = 6;
    let workers = std::env::var("REPOHARBOR_BENCH_WORKERS")
        .map_or(8, |value| value.parse::<usize>().unwrap());
    assert!(matches!(workers, 2 | 4 | 8 | 16));
    let mode = std::env::var("REPOHARBOR_BENCH_MODE").ok();
    assert!(matches!(mode.as_deref(), None | Some("additive" | "sync")));
    let source_root = benchmark_temp("REPOHARBOR_BENCH_SOURCE_DIR");
    let destination_root = benchmark_temp("REPOHARBOR_BENCH_DEST_DIR");
    let source = source_root.path().join("source");
    let files: Vec<_> = (0..COUNT)
        .map(|i| PathBuf::from(format!("{:02}/{i:05}.bin", i % 64)))
        .collect();
    let original = vec![0x5a; SIZE];
    let updated = vec![0xa5; SIZE];
    let original_time = FileTime::from_unix_time(1_700_000_000, 123_456_700);
    let updated_time = FileTime::from_unix_time(1_700_000_010, 123_456_700);
    let write = |paths: &[PathBuf], data: &[u8], mtime| {
        for path in paths {
            let file = source.join(path);
            fs::write(&file, data).unwrap();
            set_file_mtime(file, mtime).unwrap();
        }
    };
    for folder in 0..64 {
        fs::create_dir_all(source.join(format!("{folder:02}"))).unwrap();
    }
    write(&files, &original, original_time);
    eprintln!(
        "{COUNT} x {SIZE} bytes, 64 folders, {workers} workers, std, warmup=1, samples={}; source={}, destination={}",
        TRIALS - 1, source.display(), destination_root.path().display()
    );

    for (name, sync) in [("additive", false), ("sync", true)] {
        if mode.as_deref().is_some_and(|mode| mode != name) {
            continue;
        }
        let mut samples = BTreeMap::<_, Vec<Duration>>::new();
        for trial in 0..TRIALS {
            let mut orders = [
                StageOrder::Input,
                StageOrder::ByFolder,
                StageOrder::RoundRobin,
            ];
            let order_count = orders.len();
            orders.rotate_left(trial % order_count);
            if trial >= order_count {
                orders.reverse();
            }
            for order in orders {
                TEST_SETTINGS.set(Some(CopySettings {
                    workers,
                    backend: Backend::Standard,
                    order,
                }));
                let trial_dir = tempfile::tempdir_in(destination_root.path()).unwrap();
                let base = trial_dir.path().to_str().unwrap();
                let mut target = custom_folder(&source);
                target.sync_deletions = sync;
                let destination = resolve_custom_target_dest_root(&target, base).unwrap();
                for (phase, copies) in [
                    ("initial", COUNT),
                    ("incremental", UPDATED),
                    ("unchanged", 0),
                ] {
                    if phase == "incremental" {
                        write(&files[..UPDATED], &updated, updated_time);
                    }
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
                    assert_eq!(result.bytes_transferred, (copies * SIZE) as u64);
                    eprintln!(
                        "{name} {order:?} trial={trial} {phase} {:.3} ms",
                        elapsed.as_secs_f64() * 1000.0
                    );
                    if trial > 0 {
                        samples.entry((order, phase)).or_default().push(elapsed);
                    }
                }
                // Check every path and timestamp once per strategy outside the timed runs.
                if trial == 0 {
                    for (i, path) in files.iter().enumerate() {
                        let (bytes, time) = if i < UPDATED {
                            (&updated, updated_time)
                        } else {
                            (&original, original_time)
                        };
                        let saved = destination.join(path);
                        assert_eq!(&fs::read(&saved).unwrap(), bytes, "{}", path.display());
                        assert_eq!(
                            FileTime::from_last_modification_time(&fs::metadata(saved).unwrap()),
                            time,
                            "{}",
                            path.display()
                        );
                    }
                }
                write(&files[..UPDATED], &original, original_time);
                TEST_SETTINGS.set(None);
            }
        }
        for ((order, phase), mut times) in samples {
            times.sort_unstable();
            let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
            eprintln!(
                "{name} {order:?} {phase}: median={:.3} ms range={:.3}–{:.3} ms",
                ms(times[times.len() / 2]),
                ms(times[0]),
                ms(times[times.len() - 1])
            );
        }
    }
}

fn time_backup_workload() {
    use std::io::{Read, Write};

    let case = std::env::var("REPOHARBOR_BENCH_CASE").unwrap_or_else(|_| "medium".into());
    let (count, size): (usize, u64) = match case.as_str() {
        "small" | "flat" => (10_000, 4 * 1024),
        "medium" | "medium-clustered" | "mixed" => (4096, 16 * 1024),
        "large" => {
            let gib: u64 = std::env::var("REPOHARBOR_BENCH_LARGE_GIB")
                .map_or(1, |value| value.parse().unwrap());
            assert!((1..=10).contains(&gib));
            (3, gib * 1024 * 1024 * 1024)
        }
        _ => panic!("unknown benchmark workload: {case}"),
    };
    let mode = std::env::var("REPOHARBOR_BENCH_MODE").unwrap_or_else(|_| "sync".into());
    assert!(matches!(mode.as_str(), "additive" | "sync"));
    let managed = std::env::var_os("REPOHARBOR_BENCH_MANAGED").is_some();
    let journaled = std::env::var_os("REPOHARBOR_BENCH_JOURNAL").is_some();
    let changed = count.div_ceil(100);
    let rclone_port = std::env::var("REPOHARBOR_BENCH_RCLONE_PORT")
        .ok()
        .map(|v| v.parse::<u16>().unwrap());
    assert!(rclone_port.is_none() || mode == "sync");
    let source_root = benchmark_temp("REPOHARBOR_BENCH_SOURCE_DIR");
    let destination_root = benchmark_temp("REPOHARBOR_BENCH_DEST_DIR");
    let source = source_root.path().join("source");
    let files: Vec<_> = (0..count)
        .map(|i| {
            let path = match case.as_str() {
                "flat" | "large" => format!("{i:05}.bin"),
                "mixed" => format!("{:02}/a/b/c/{i:05}.bin", i % 64),
                _ => format!("{:02}/{i:05}.bin", i % 64),
            };
            let size = if case == "mixed" && i % 50 == 0 {
                1024 * 1024
            } else {
                size
            };
            (PathBuf::from(path), size)
        })
        .collect();
    // Keep the fixture, creation order and verification order identical. Only the
    // 41 modified paths differ between medium (41 parents) and medium-clustered (one).
    let stride = if case == "medium-clustered" { 64 } else { 1 };
    let updates = || files.iter().step_by(stride).take(changed);
    let updated_bytes: u64 = updates().map(|(_, size)| *size).sum();
    let total_bytes: u64 = files.iter().map(|(_, size)| *size).sum();
    let original = vec![0x5a; 1024 * 1024];
    let updated = vec![0xa5; original.len()];
    let mut buffer = vec![0; original.len()];
    let mtime = |seconds| FileTime::from_unix_time(seconds, 123_456_700);
    let write_file = |file: &Path, size: u64, data: &[u8], time| {
        let mut out = fs::File::create(file).unwrap();
        let mut remaining = size;
        while remaining > 0 {
            let chunk = remaining.min(data.len() as u64);
            out.write_all(&data[..chunk as usize]).unwrap();
            remaining -= chunk;
        }
        drop(out);
        set_file_mtime(file, time).unwrap();
    };
    eprintln!(
        "{mode} {case}: source={}, destination={}, warmup=1, samples=5, managed={managed}, journal={journaled}, rclone={}",
        source.display(), destination_root.path().display(), rclone_port.is_some()
    );
    for (path, size) in &files {
        let file = source.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_file(&file, *size, &original, mtime(1_700_000_000));
    }
    let mut samples = std::collections::BTreeMap::<_, Vec<Duration>>::new();
    for trial in 0..6 {
        let trial_dir = tempfile::tempdir_in(destination_root.path()).unwrap();
        let base = trial_dir.path().to_str().unwrap();
        let mut target = custom_folder(&source);
        target.sync_deletions = mode == "sync";
        let cache_dir = trial_dir.path().join("bench-journal");
        let mut cache = journaled.then(|| crate::journal::Cache::new(cache_dir.clone()));
        let destination = resolve_custom_target_dest_root(&target, base).unwrap();
        let reference = trial_dir.path().join("rclone");
        for (stage, copies) in [
            ("initial", count),
            ("incremental", changed),
            ("unchanged", 0),
            ("reopened", 0),
        ] {
            let bytes = match stage {
                "initial" => total_bytes,
                "incremental" => updated_bytes,
                _ => 0,
            };
            if stage == "incremental" {
                for (path, size) in updates() {
                    write_file(&source.join(path), *size, &updated, mtime(1_700_000_010));
                }
            }
            if stage == "reopened" {
                target = serde_json::from_slice(&serde_json::to_vec(&target).unwrap()).unwrap();
                cache = journaled.then(|| crate::journal::Cache::new(cache_dir.clone()));
            }
            for reference_run in [trial % 2 == 1, trial % 2 == 0] {
                let (engine, output, time) = if reference_run {
                    let Some(port) = rclone_port else { continue };
                    ("rclone", &reference, time_rclone(&source, &reference, port))
                } else {
                    #[cfg(windows)]
                    crate::journal::take_index_metrics();
                    let start = Instant::now();
                    let catalog =
                        managed.then(|| crate::catalog::Catalog::open(trial_dir.path()).unwrap());
                    let result = backup_custom_target(
                        &mut target,
                        base,
                        BackupOptions {
                            catalog: catalog.as_ref(),
                            journal: cache.as_ref(),
                            ..Default::default()
                        },
                        &|_| Ok(()),
                        |_, _, _, _, _| {},
                    );
                    let commit = Instant::now();
                    if let Some(catalog) = catalog {
                        catalog.commit().unwrap();
                    }
                    let commit_time = commit.elapsed();
                    let elapsed = start.elapsed();
                    assert!(result.success, "{}", result.message);
                    assert_eq!(result.source_files_copied, copies);
                    assert_eq!(result.bytes_transferred, bytes);
                    #[cfg(windows)]
                    if journaled {
                        let (index_time, opens) = crate::journal::take_index_metrics();
                        eprintln!(
                            "trial={trial} {stage} IndexMs={:.3} IndexedFileChecks={opens} {}",
                            index_time.as_secs_f64() * 1000.0,
                            result.message
                        );
                    }
                    if let Some(metrics) = fs::read_dir(trial_dir.path().join("Logs"))
                        .unwrap()
                        .filter_map(Result::ok)
                        .filter_map(|log| fs::read_to_string(log.path()).ok())
                        .find_map(|log| {
                            log.lines()
                                .last()
                                .and_then(|last| last.split_once(", CopyWorkers: "))
                                .map(|(_, metrics)| metrics.to_owned())
                        })
                    {
                        eprintln!(
                            "trial={trial} {stage} workers={metrics}, CatalogCommitMs: {:.3}",
                            commit_time.as_secs_f64() * 1000.0
                        );
                    }
                    ("RepoHarbor", &destination, elapsed)
                };
                eprintln!(
                    "{engine} trial={trial} {stage} {:.3} ms, {:.0} files/s, {:.1} MiB/s",
                    time.as_secs_f64() * 1000.0,
                    copies as f64 / time.as_secs_f64(),
                    bytes as f64 / (1024.0 * 1024.0 * time.as_secs_f64())
                );
                if trial > 0 {
                    samples.entry((engine, stage)).or_default().push(time);
                }
                // Validate every file after the two writing phases. The other
                // phases assert zero copies and use the same verified fixture.
                if copies == 0 {
                    continue;
                }
                for (i, (path, size)) in files.iter().enumerate() {
                    let expected = if stage != "initial" && i % stride == 0 && i / stride < changed
                    {
                        &updated
                    } else {
                        &original
                    };
                    let mut saved = fs::File::open(output.join(path)).unwrap();
                    assert_eq!(saved.metadata().unwrap().len(), *size);
                    let mut remaining = *size;
                    while remaining > 0 {
                        let chunk = remaining.min(buffer.len() as u64);
                        saved.read_exact(&mut buffer[..chunk as usize]).unwrap();
                        assert_eq!(
                            &buffer[..chunk as usize],
                            &expected[..chunk as usize],
                            "{}",
                            path.display()
                        );
                        remaining -= chunk;
                    }
                }
            }
        }
        for (path, size) in updates() {
            write_file(&source.join(path), *size, &original, mtime(1_700_000_000));
        }
    }
    for ((engine, stage), mut times) in samples {
        times.sort_unstable();
        let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
        eprintln!(
            "{engine} {stage}: median={:.3} ms range={:.3}–{:.3} ms",
            ms(times[times.len() / 2]),
            ms(times[0]),
            ms(times[times.len() - 1])
        );
    }
}
