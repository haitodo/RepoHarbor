mod scheduler;
mod storage;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
use crate::backup::remove_file_safely;
use crate::backup::{install_temp_file, CopyStats};
use crate::catalog::Catalog;
use filetime::{set_file_mtime, FileTime};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use tempfile::TempPath;

pub(crate) use scheduler::{stage_jobs, StageOrder};

const STAGING_BATCH_SIZE: usize = 128;

#[cfg(windows)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

#[derive(Default)]
pub(crate) struct CopyMetrics {
    pub(crate) discovery: Duration,
    pub(crate) comparison: Duration,
    pub(crate) staging: Duration,
    pub(crate) recheck: Duration,
    pub(crate) publication: Duration,
    pub(crate) catalog: Duration,
    pub(crate) ledger_read: Duration,
    pub(crate) ledger_write: Duration,
    pub(crate) workers: usize,
}

impl fmt::Display for CopyMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.discovery.is_zero() {
            return Ok(());
        }
        write!(
            f,
            ", CopyWorkers: {}, ScanMs: {:.3}, CompareMs: {:.3}, StageMs: {:.3}, RecheckMs: {:.3}, PublishMs: {:.3}, CatalogMs: {:.3}, LedgerReadMs: {:.3}, LedgerWriteMs: {:.3}",
            self.workers,
            self.discovery.as_secs_f64() * 1000.0,
            self.comparison.as_secs_f64() * 1000.0,
            self.staging.as_secs_f64() * 1000.0,
            self.recheck.as_secs_f64() * 1000.0,
            self.publication.as_secs_f64() * 1000.0,
            self.catalog.as_secs_f64() * 1000.0,
            self.ledger_read.as_secs_f64() * 1000.0,
            self.ledger_write.as_secs_f64() * 1000.0,
        )
    }
}

pub(crate) fn timed<T>(elapsed: &mut Duration, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = run();
    *elapsed += start.elapsed();
    result
}

#[derive(Clone, Copy, Default, Debug)]
pub(crate) enum Backend {
    #[default]
    Standard,
    #[cfg(all(windows, test))]
    CopyFile2,
    #[cfg(all(windows, test))]
    CopyFileEx,
    #[cfg(all(windows, test))]
    CopyFileExUnbuffered,
}

#[derive(Clone, Copy)]
pub(crate) struct CopySettings {
    pub(crate) workers: usize,
    pub(crate) backend: Backend,
    pub(crate) order: StageOrder,
}

impl CopySettings {
    pub(crate) fn for_paths(source: &Path, staging: &Path, jobs: usize) -> Self {
        #[cfg(test)]
        if let Some(settings) = TEST_SETTINGS.get() {
            return settings;
        }
        let workers = if jobs > 1 {
            storage::workers(source, staging).min(jobs)
        } else {
            jobs
        };
        // On NVMe, interleaving large sets of small files reduced the time
        // spent writing to the same directory from multiple workers.
        let order = if workers == 8 && jobs >= STAGING_BATCH_SIZE {
            StageOrder::RoundRobin
        } else {
            StageOrder::Input
        };
        Self {
            workers,
            backend: Backend::Standard,
            order,
        }
    }

    pub(crate) fn small_file_order<'a>(
        &self,
        mut jobs: impl Iterator<Item = &'a CopyJob>,
    ) -> StageOrder {
        const SMALL_FILE_LIMIT: u64 = 1024 * 1024;
        if self.order != StageOrder::Input
            && self.workers > 1
            && jobs.all(|job| job.size() < SMALL_FILE_LIMIT)
        {
            self.order
        } else {
            StageOrder::Input
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_SETTINGS: std::cell::Cell<Option<CopySettings>> = const { std::cell::Cell::new(None) };
}

#[derive(PartialEq, Eq)]
struct SourceStamp {
    size: u64,
    modified: SystemTime,
}

impl SourceStamp {
    fn read(meta: &fs::Metadata) -> io::Result<Self> {
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "コピー元がファイルではありません。",
            ));
        }
        Ok(Self {
            size: meta.len(),
            modified: meta.modified()?,
        })
    }
}

pub(crate) struct CopyJob {
    pub(crate) source: PathBuf,
    pub(crate) destination: PathBuf,
    expected: SourceStamp,
    flush_before_publish: bool,
}

impl CopyJob {
    pub(crate) fn new(
        source: PathBuf,
        destination: PathBuf,
        size: u64,
        modified: SystemTime,
    ) -> Self {
        Self {
            source,
            destination,
            expected: SourceStamp { size, modified },
            flush_before_publish: false,
        }
    }

    pub(crate) fn from_metadata(
        source: &Path,
        destination: &Path,
        meta: &fs::Metadata,
    ) -> io::Result<Self> {
        Ok(Self {
            source: source.to_owned(),
            destination: destination.to_owned(),
            expected: SourceStamp::read(meta)?,
            flush_before_publish: false,
        })
    }

    pub(crate) fn size(&self) -> u64 {
        self.expected.size
    }

    pub(crate) fn with_flush(mut self, flush: bool) -> Self {
        self.flush_before_publish = flush;
        self
    }

    pub(crate) fn modified(&self) -> SystemTime {
        self.expected.modified
    }

    pub(crate) fn parent(&self) -> &Path {
        self.destination.parent().unwrap()
    }

    fn changed(&self) -> io::Error {
        io::Error::other(format!(
            "コピー元のファイルが変更されました: {}",
            self.source.display()
        ))
    }

    fn recheck(&self) -> io::Result<()> {
        if SourceStamp::read(&fs::metadata(&self.source)?)? != self.expected {
            return Err(self.changed());
        }
        Ok(())
    }

    pub(crate) fn stage(&self, temp: &Path, backend: Backend) -> io::Result<()> {
        let before = fs::metadata(&self.source)?;
        if SourceStamp::read(&before)? != self.expected {
            return Err(self.changed());
        }
        match backend {
            Backend::Standard => {
                if fs::copy(&self.source, temp)? != self.expected.size {
                    return Err(self.changed());
                }
            }
            #[cfg(all(windows, test))]
            backend => windows::copy(&self.source, temp, backend)?,
        }
        self.recheck()?;
        let copied = fs::metadata(temp)?;
        if copied.len() != self.expected.size {
            return Err(self.changed());
        }
        let set_time = copied.modified()? != self.expected.modified;
        if set_time || self.flush_before_publish {
            // Windows requires write access to set the time or flush the staged file.
            #[cfg(windows)]
            if copied.permissions().readonly() {
                let mut writable = copied.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                writable.set_readonly(false);
                fs::set_permissions(temp, writable)?;
            }
            let finalize = || -> io::Result<()> {
                if set_time {
                    set_file_mtime(temp, FileTime::from_last_modification_time(&before))?;
                }
                if self.flush_before_publish {
                    #[cfg(windows)]
                    let file = fs::OpenOptions::new().write(true).open(temp)?;
                    #[cfg(not(windows))]
                    let file = fs::File::open(temp)?;
                    file.sync_all()?;
                }
                Ok(())
            };
            let result = finalize();
            #[cfg(windows)]
            if copied.permissions().readonly() {
                fs::set_permissions(temp, copied.permissions())?;
            }
            result?;
        }
        Ok(())
    }
}

struct StagedFile {
    temp: Option<TempPath>,
    #[cfg(windows)]
    destination_exists: bool,
}

impl StagedFile {
    fn stage(job: &CopyJob, backend: Backend) -> io::Result<Self> {
        #[cfg(windows)]
        let destination_exists = windows::destination_exists(&job.destination)?;
        let staged = Self {
            temp: Some(
                tempfile::Builder::new()
                    .prefix(".repoharbor-")
                    .tempfile_in(job.destination.parent().unwrap())?
                    .into_temp_path(),
            ),
            #[cfg(windows)]
            destination_exists,
        };
        job.stage(staged.temp.as_ref().unwrap(), backend)?;
        Ok(staged)
    }

    fn publish(mut self, destination: &Path) -> io::Result<()> {
        let temp = self.temp.as_ref().unwrap();
        #[cfg(windows)]
        if !self.destination_exists {
            // With no replace flag, a new DOS alias or concurrently created name
            // cannot cause a planned new file to overwrite another destination.
            publish_new(temp, destination)?;
            self.temp.take().unwrap().disable_cleanup(true);
            return Ok(());
        }
        install_temp_file(temp, destination)?;
        self.temp.take().unwrap().disable_cleanup(true);
        Ok(())
    }
}

pub(crate) fn publish_new(staged: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        windows::publish_new(staged, destination)
    }
    #[cfg(not(windows))]
    {
        match destination.symlink_metadata() {
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::rename(staged, destination),
            Err(e) => Err(e),
        }
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(temp) = &self.temp {
            // TempPath's ordinary cleanup cannot remove a read-only copy.
            let path: &Path = temp.as_ref();
            if path
                .symlink_metadata()
                .is_ok_and(|meta| meta.permissions().readonly())
            {
                let _ = remove_file_safely(path);
            }
        }
    }
}

pub(crate) fn destination_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        if let Some(path) = path.to_str().filter(|path| path.is_ascii()) {
            return PathBuf::from(path.to_ascii_uppercase());
        }
        let units: Vec<_> = path
            .as_os_str()
            .encode_wide()
            .map(|unit| {
                // Windows filename folding maps UTF-16 units without expanding
                // distinct names such as "straße" and "strasse" into one key.
                if let Some(ch) = char::from_u32(unit.into()) {
                    let mut upper = ch.to_uppercase();
                    if let Some(mapped) = upper
                        .next()
                        .and_then(|ch| u16::try_from(u32::from(ch)).ok())
                    {
                        if upper.next().is_none() {
                            return mapped;
                        }
                    }
                }
                unit
            })
            .collect();
        std::ffi::OsString::from_wide(&units).into()
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

/// Prepare each distinct parent once. Workers only write private, same-volume files.
pub(crate) fn copy_additive(
    source: &Path,
    destination_root: &Path,
    mut jobs: Vec<CopyJob>,
    catalog: Option<&Catalog>,
    stats: &mut CopyStats,
    metrics: &mut CopyMetrics,
    mut report: impl FnMut(&CopyStats),
) -> Result<(), String> {
    if jobs.is_empty() {
        report(stats);
        return Ok(());
    }
    let prepare = |jobs: &mut [CopyJob]| -> io::Result<()> {
        let root = crate::backup::resolved_path(destination_root)?;
        let mut parents = HashMap::<PathBuf, PathBuf>::new();
        let mut destinations = HashSet::new();
        for job in jobs {
            let parent = job.destination.parent().unwrap();
            if !parents.contains_key(parent) {
                let resolved = crate::backup::resolved_path(parent)?;
                if !resolved.starts_with(&root) {
                    return Err(io::Error::other(format!(
                        "保存先の範囲外を指すフォルダです: {}",
                        parent.display()
                    )));
                }
                fs::create_dir_all(&resolved)?;
                parents.insert(parent.to_owned(), resolved);
            }
            let file = parents[parent].join(job.destination.file_name().unwrap());
            if !destinations.insert(destination_key(&file)) {
                return Err(io::Error::other(format!(
                    "保存先のファイル名が重複しています: {}",
                    file.display()
                )));
            }
            job.destination = file;
        }
        Ok(())
    };
    timed(&mut metrics.discovery, || prepare(&mut jobs)).map_err(|e| e.to_string())?;
    let settings = CopySettings::for_paths(source, destination_root, jobs.len());
    metrics.workers = settings.workers;
    let order = settings.small_file_order(jobs.iter());
    if order != StageOrder::Input {
        // Distribute folders across the bounded staging batches. ByFolder
        // still assigns each folder within a batch to a single worker.
        jobs = timed(&mut metrics.staging, || {
            scheduler::interleave_jobs(jobs, CopyJob::parent)
        });
    }
    let batch_order = if order == StageOrder::ByFolder {
        order
    } else {
        StageOrder::Input
    };
    // Keep the number of unpublished files bounded for large additive backups.
    for batch in jobs.chunks(STAGING_BATCH_SIZE) {
        let staged = timed(&mut metrics.staging, || {
            stage_jobs(
                batch,
                settings.workers,
                batch_order,
                CopyJob::parent,
                |job| {
                    StagedFile::stage(job, settings.backend)
                        .map_err(|e| format!("{}: {e}", job.source.display()))
                },
            )
        })?;
        for (job, temp) in batch.iter().zip(staged) {
            let publish = || -> io::Result<()> {
                timed(&mut metrics.recheck, || job.recheck())?;
                if job.flush_before_publish {
                    // prepare() pinned the resolved parent before staging. Recheck it and the
                    // leaf before using the staged path or replacing the destination.
                    if job.parent().canonicalize()? != job.parent() {
                        return Err(io::Error::other(
                            "公開前に保存先の親フォルダが変わりました。",
                        ));
                    }
                    match job.destination.symlink_metadata() {
                        Ok(m) if m.is_file() && !crate::sync::is_link(&m) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                        _ => {
                            return Err(io::Error::other("保存先が通常のファイルではありません。"))
                        }
                    }
                }
                if let Some(catalog) = catalog {
                    timed(&mut metrics.catalog, || {
                        catalog.before_file_in_resolved_parent(&job.destination)
                    })?;
                }
                timed(&mut metrics.publication, || temp.publish(&job.destination))?;
                if let Some(catalog) = catalog {
                    timed(&mut metrics.catalog, || {
                        let _ = catalog.copied(job.modified(), &job.destination);
                    });
                }
                Ok(())
            };
            publish().map_err(|e| format!("{}: {e}", job.destination.display()))?;
            stats.copied += 1;
            stats.bytes += job.size();
            if stats.copied.is_multiple_of(50) {
                report(stats);
            }
        }
        report(stats);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn copy_file_safely(source: &Path, destination: &Path) -> io::Result<u64> {
    fs::create_dir_all(destination.parent().unwrap())?;
    let destination = crate::backup::resolved_path(destination.parent().unwrap())?
        .join(destination.file_name().unwrap());
    let job = CopyJob::from_metadata(source, &destination, &fs::metadata(source)?)?;
    StagedFile::stage(&job, Backend::Standard)?.publish(&destination)?;
    Ok(job.size())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(source: &Path, destination: &Path, name: &str) -> CopyJob {
        let source = source.join(name);
        CopyJob::from_metadata(
            &source,
            &destination.join(name),
            &source.metadata().unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn changed_source_aborts_the_batch_without_publishing_staged_files() {
        let source = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            fs::write(source.path().join(name), b"new").unwrap();
            fs::write(dest.path().join(name), b"old").unwrap();
        }
        let jobs = ["a", "b"].map(|name| job(source.path(), dest.path(), name));
        fs::write(source.path().join("b"), b"changed since planning").unwrap();
        let mut stats = CopyStats::default();
        let result = copy_additive(
            source.path(),
            dest.path(),
            Vec::from(jobs),
            None,
            &mut stats,
            &mut CopyMetrics::default(),
            |_| {},
        );
        assert!(result.is_err());
        assert_eq!(stats.copied, 0);
        assert_eq!(stats.bytes, 0);
        for name in ["a", "b"] {
            assert_eq!(fs::read(dest.path().join(name)).unwrap(), b"old");
        }
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 2);
    }

    #[test]
    fn publication_failure_counts_only_files_already_installed() {
        let source = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            fs::write(source.path().join(name), b"new").unwrap();
        }
        fs::create_dir(dest.path().join("b")).unwrap();
        let jobs = ["a", "b", "c"].map(|name| job(source.path(), dest.path(), name));
        let mut stats = CopyStats::default();
        let result = copy_additive(
            source.path(),
            dest.path(),
            Vec::from(jobs),
            None,
            &mut stats,
            &mut CopyMetrics::default(),
            |_| {},
        );
        assert!(result.is_err());
        assert_eq!(stats.copied, 1);
        assert_eq!(stats.bytes, 3);
        assert_eq!(fs::read(dest.path().join("a")).unwrap(), b"new");
        assert!(dest.path().join("b").is_dir());
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn case_aliases_cannot_share_a_destination() {
        let source = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            fs::write(source.path().join(name), name).unwrap();
        }
        let jobs = [("a", "name"), ("b", "NAME")].map(|(name, output)| {
            let mut job = job(source.path(), dest.path(), name);
            job.destination.set_file_name(output);
            job
        });
        assert!(copy_additive(
            source.path(),
            dest.path(),
            Vec::from(jobs),
            None,
            &mut CopyStats::default(),
            &mut CopyMetrics::default(),
            |_| {},
        )
        .is_err());
        assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
        assert_ne!(
            destination_key(Path::new("straße")),
            destination_key(Path::new("strasse"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn native_backends_preserve_contents_and_readonly_mtime_at_long_paths() {
        let temp = tempfile::tempdir().unwrap();
        let long = (0..5).fold(temp.path().to_owned(), |path, _| {
            path.join("日本語の長いフォルダ名".repeat(5))
        });
        fs::create_dir_all(&long).unwrap();
        let source = long.join("コピー元.bin");
        let mtime = FileTime::from_unix_time(1_700_000_000, 123_456_700);
        fs::write(&source, b"backup").unwrap();
        set_file_mtime(&source, mtime).unwrap();
        let mut permissions = source.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&source, permissions).unwrap();
        for backend in [
            Backend::Standard,
            Backend::CopyFile2,
            Backend::CopyFileEx,
            Backend::CopyFileExUnbuffered,
        ] {
            let staged = tempfile::NamedTempFile::new_in(&long)
                .unwrap()
                .into_temp_path();
            let job = CopyJob::from_metadata(
                &source,
                &long.join("dest.bin"),
                &source.metadata().unwrap(),
            )
            .unwrap();
            job.stage(staged.as_ref(), backend).unwrap();
            assert_eq!(fs::read(&staged).unwrap(), b"backup");
            let meta = fs::metadata(&staged).unwrap();
            assert!(meta.permissions().readonly(), "{backend:?}");
            assert_eq!(
                FileTime::from_last_modification_time(&meta),
                mtime,
                "{backend:?}"
            );
            remove_file_safely(staged.as_ref()).unwrap();
        }
        remove_file_safely(&source).unwrap();
    }
}
