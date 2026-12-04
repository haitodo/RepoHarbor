use crate::backup::remove_dir_all_safely;
use crate::config::write_atomic;
use crate::models::{AppConfig, BackupResult};
use crate::sync::{destination_tree, is_link, RETIRED_FOLDER};
use chrono::{DateTime, Duration, Local, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, Metadata};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RetentionPolicy {
    pub days: Option<u32>,
    pub started_at: Option<DateTime<Utc>>,
    approved_archives: BTreeMap<String, DateTime<Utc>>,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            days: Some(30),
            started_at: None,
            approved_archives: BTreeMap::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionChange {
    days: Option<u32>,
    confirmed_archives: Option<BTreeSet<String>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPreview {
    archives: Vec<PreviewArchive>,
    unavailable: Vec<String>,
}

#[derive(Serialize)]
struct PreviewArchive {
    id: String,
    path: String,
    items: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveRecord {
    id: String,
    retired_at: DateTime<Utc>,
}

struct Archive {
    path: PathBuf,
    id: String,
    retired_at: Option<DateTime<Utc>>,
}

impl RetentionPolicy {
    fn active(&self) -> Option<u32> {
        self.days.filter(|&days| days > 0)
    }

    fn effective_date(&self, archive: &Archive) -> Option<DateTime<Utc>> {
        self.active()?;
        self.approved_archives
            .get(&archive.id)
            .copied()
            .or_else(|| {
                archive
                    .retired_at
                    .filter(|&retired| self.started_at.is_none_or(|started| retired >= started))
            })
    }
}

fn folder(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => Ok(Some(metadata)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn looks_like_archive(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.rsplit_once('-'))
        .is_some_and(|(prefix, suffix)| {
            !prefix.is_empty()
                && suffix.len() == 6
                && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

fn archive_id(path: &Path, metadata: &Metadata) -> io::Result<String> {
    let path = path.canonicalize()?;
    let mut digest = Sha256::new();
    digest.update(path.as_os_str().as_encoded_bytes());
    if let Ok(created) = metadata.created() {
        let created = DateTime::<Utc>::from(created);
        digest.update(created.timestamp().to_le_bytes());
        digest.update(created.timestamp_subsec_nanos().to_le_bytes());
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn record_path(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().as_encoded_bytes();
    let digest = Sha256::digest(name);
    path.with_file_name(format!(".retirement-{digest:x}.json"))
}

pub fn keep_archive(archive: tempfile::TempDir) -> Result<PathBuf, String> {
    let path = archive.path();
    let metadata = folder(path)
        .map_err(|e| e.to_string())?
        .ok_or("退避フォルダが見つかりません。")?;
    let id = archive_id(path, &metadata).map_err(|e| e.to_string())?;
    let record = ArchiveRecord {
        id,
        retired_at: Utc::now(),
    };
    let data = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    write_atomic(&record_path(path), &data)?;
    Ok(archive.keep())
}

fn read_record(path: &Path, id: &str) -> Option<DateTime<Utc>> {
    let path = record_path(path);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || is_link(&meta) || meta.len() > 4096 {
        return None;
    }
    let record: ArchiveRecord = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (record.id == id).then_some(record.retired_at)
}

fn retirement_roots(base: &Path, managed_layout: bool) -> io::Result<Vec<PathBuf>> {
    let mut roots = vec![base.join(RETIRED_FOLDER)];
    if managed_layout {
        for name in ["Repositories", "GitMirror"] {
            let path = base.join(name);
            if folder(&path)?.is_some() {
                roots.push(path.join(RETIRED_FOLDER));
            }
        }
        let files = base.join("Files");
        if folder(&files)?.is_some() {
            for category in fs::read_dir(files)? {
                let category = category?.path();
                if folder(&category)?.is_some() {
                    roots.push(category.join(RETIRED_FOLDER));
                }
            }
        }
    }
    Ok(roots)
}

fn collect_archives(base: &Path, managed_layout: bool) -> io::Result<Vec<Archive>> {
    let base = base.canonicalize()?;
    if !base.is_dir()
        || base.ancestors().any(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(RETIRED_FOLDER))
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "保存先が無効です。",
        ));
    }
    let mut archives = Vec::new();
    for root in retirement_roots(&base, managed_layout)? {
        if folder(&root)?.is_none() {
            continue;
        }
        for item in fs::read_dir(&root)? {
            let path = item?.path();
            if looks_like_archive(&path) {
                if let Some(metadata) = folder(&path)? {
                    let id = archive_id(&path, &metadata)?;
                    let retired_at = read_record(&path, &id);
                    archives.push(Archive {
                        path,
                        id,
                        retired_at,
                    });
                }
            }
        }
    }
    Ok(archives)
}

pub fn preview(config: &AppConfig, next_destination: &str) -> RetentionPreview {
    let mut destinations = BTreeMap::new();
    for base in [config.backup_destination.as_str(), next_destination] {
        if !base.trim().is_empty() {
            destinations.insert(base.trim(), true);
        }
    }
    for target in &config.custom_targets {
        if let Some(base) = target
            .custom_destination
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            destinations.entry(base).or_insert(false);
        }
    }
    let mut unavailable = Vec::new();
    let mut seen = HashSet::new();
    let mut archives = Vec::new();
    for (base, managed_layout) in destinations {
        match collect_archives(Path::new(base), managed_layout) {
            Ok(entries) => {
                for entry in entries {
                    if config.retired_retention.effective_date(&entry).is_none()
                        && seen.insert(entry.id.clone())
                    {
                        let path = entry.path.display().to_string();
                        match destination_tree(&entry.path) {
                            Ok(tree) => archives.push(PreviewArchive {
                                id: entry.id,
                                path,
                                items: tree.keys().map(|item| item.display().to_string()).collect(),
                            }),
                            Err(_) => unavailable.push(path),
                        }
                    }
                }
            }
            Err(_) => unavailable.push(base.to_owned()),
        }
    }
    archives.sort_by(|a, b| a.path.cmp(&b.path));
    RetentionPreview {
        archives,
        unavailable,
    }
}

pub fn apply_change(
    current: &AppConfig,
    next_destination: &str,
    change: RetentionChange,
) -> Result<RetentionPolicy, String> {
    let Some(days) = change.days else {
        return Ok(RetentionPolicy {
            days: None,
            ..RetentionPolicy::default()
        });
    };
    if days == 0 {
        return Err("保管日数は1日以上を指定してください。".into());
    }
    let mut policy = current.retired_retention.clone();
    if let Some(confirmed) = change.confirmed_archives {
        let available: BTreeSet<_> = preview(current, next_destination)
            .archives
            .into_iter()
            .map(|archive| archive.id)
            .collect();
        if available != confirmed {
            return Err("退避分の一覧が変わりました。もう一度確認してください。".into());
        }
        let now = Utc::now();
        if policy.active().is_none() {
            policy.started_at = Some(now);
            policy.approved_archives.clear();
        }
        let start = policy.started_at.unwrap_or(now);
        policy
            .approved_archives
            .extend(confirmed.into_iter().map(|id| (id, start)));
    } else if policy.active().is_none() {
        return Err("既存の退避分を確認してから保管日数を有効にしてください。".into());
    }
    policy.days = Some(days);
    Ok(policy)
}

fn remove_expired(archive: &Archive) -> Result<(), String> {
    let root = archive
        .path
        .parent()
        .ok_or("退避フォルダの場所が無効です。")?;
    let verified_root = root.canonicalize().map_err(|e| e.to_string())?;
    let canonical = archive.path.canonicalize().map_err(|e| e.to_string())?;
    let metadata = folder(&archive.path)
        .map_err(|e| e.to_string())?
        .ok_or("退避フォルダが変わりました。")?;
    if root.file_name().is_none_or(|name| name != RETIRED_FOLDER)
        || folder(root).map_err(|e| e.to_string())?.is_none()
        || canonical.parent() != Some(verified_root.as_path())
        || archive_id(&archive.path, &metadata).map_err(|e| e.to_string())? != archive.id
    {
        return Err("退避フォルダが変わりました。".to_owned());
    }
    destination_tree(&archive.path)?;
    remove_dir_all_safely(&archive.path).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(record_path(&archive.path));
    Ok(())
}

fn purge_expired(
    base: &Path,
    managed_layout: bool,
    policy: &RetentionPolicy,
    now: DateTime<Utc>,
) -> Result<(usize, Vec<String>), io::Error> {
    let Some(days) = policy.active() else {
        return Ok((0, Vec::new()));
    };
    let duration = Duration::days(i64::from(days));
    let mut removed = 0;
    let mut events = Vec::new();
    for archive in collect_archives(base, managed_layout)? {
        if policy
            .effective_date(&archive)
            .is_some_and(|date| now.signed_duration_since(date) >= duration)
        {
            match remove_expired(&archive) {
                Ok(()) => {
                    removed += 1;
                    events.push(format!(
                        "期限切れの退避分を削除しました: {}",
                        archive.path.display()
                    ));
                }
                Err(error) => events.push(format!(
                    "退避分を削除できませんでした: {}: {error}",
                    archive.path.display()
                )),
            }
        }
    }
    Ok((removed, events))
}

pub fn after_success(
    policy: &RetentionPolicy,
    cleaned: &mut HashSet<PathBuf>,
    base: &Path,
    global: Option<&Path>,
    result: &mut BackupResult,
) {
    if !result.success || policy.active().is_none() {
        return;
    }
    let Ok(base) = base.canonicalize() else {
        return;
    };
    if !cleaned.insert(base.clone()) {
        return;
    }
    let managed_layout = global
        .and_then(|path| path.canonicalize().ok())
        .is_some_and(|path| path == base);
    let (count, events) =
        purge_expired(&base, managed_layout, policy, Utc::now()).unwrap_or_else(|e| {
            (
                0,
                vec![format!("退避分の保管期間を確認できませんでした: {e}")],
            )
        });
    result.expired_retirements = count;
    if !events.is_empty() {
        let log = (|| -> io::Result<()> {
            let logs = base.join("Logs");
            fs::create_dir_all(&logs)?;
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(logs.join(format!("backup_{}.log", Local::now().format("%Y%m%d"))))?;
            for event in events {
                writeln!(file, "[{}] {}", result.timestamp, event)?;
            }
            Ok(())
        })();
        if let Err(error) = log {
            result.message.push_str(&format!(
                "（退避分の処理をログに記録できませんでした: {error}）"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(parent: &Path, name: &str, date: Option<DateTime<Utc>>) -> PathBuf {
        let path = parent.join(RETIRED_FOLDER).join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("saved.txt"), b"retired data").unwrap();
        if let Some(retired_at) = date {
            let metadata = fs::metadata(&path).unwrap();
            let id = archive_id(&path, &metadata).unwrap();
            let data = serde_json::to_string(&ArchiveRecord { id, retired_at }).unwrap();
            write_atomic(&record_path(&path), &data).unwrap();
        }
        path
    }

    #[test]
    fn default_retention_acts_only_after_success_at_the_same_destination() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("backup");
        let other = temp.path().join("other-backup");
        let now = Utc::now();
        let expired = archive(
            &base.join("Repositories"),
            "work-abcdef",
            Some(now - Duration::days(31)),
        );
        let fresh = archive(
            &base.join("GitMirror"),
            "fresh-abc123",
            Some(now - Duration::days(29)),
        );
        let new_archive =
            keep_archive(crate::sync::retirement_folder(&base.join("GitMirror/demo.git")).unwrap())
                .unwrap();
        fs::write(new_archive.join("saved.txt"), b"new retirement").unwrap();
        let other_expired = archive(&other, "custom-abc123", Some(now - Duration::days(31)));
        let old_without_date = archive(&base.join("Files/Documents"), "legacy-abc123", None);
        let arbitrary = archive(&base, "manual folder", Some(now - Duration::days(31)));
        let policy: RetentionPolicy = serde_json::from_str("{}").unwrap();
        assert_eq!(policy.days, Some(30));
        let entries = collect_archives(&base, true).unwrap();
        assert!(entries.iter().any(|entry| {
            entry.path == new_archive.canonicalize().unwrap()
                && entry.retired_at.is_some_and(|date| date >= now)
        }));
        let mut cleaned = HashSet::new();
        let mut run = BackupResult::default();
        after_success(&policy, &mut cleaned, &base, Some(&base), &mut run);
        assert!(expired.exists());
        assert!(cleaned.is_empty());

        run.success = true;
        run.skipped = true;
        after_success(&policy, &mut cleaned, &base, Some(&base), &mut run);
        assert_eq!(run.expired_retirements, 1);
        assert!(!expired.exists());
        assert!(!record_path(&expired).exists());
        for retained in [fresh, new_archive, old_without_date, arbitrary] {
            assert!(
                retained.join("saved.txt").is_file(),
                "{}",
                retained.display()
            );
        }
        assert!(other_expired.exists());
        after_success(&policy, &mut cleaned, &other, Some(&base), &mut run);
        assert_eq!(run.expired_retirements, 1);
        assert!(!other_expired.exists());
    }

    #[test]
    fn confirms_existing_archives_and_starts_their_retention_on_activation() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("backup");
        let original = archive(&base, "original-abc123", None);
        let mut config = AppConfig {
            backup_destination: base.display().to_string(),
            retired_retention: RetentionPolicy {
                days: None,
                ..Default::default()
            },
            ..AppConfig::default()
        };
        let back = &config.backup_destination;
        let before = preview(&config, back);
        assert_eq!(before.archives.len(), 1);
        assert_eq!(before.archives[0].items, ["saved.txt"]);
        assert!(apply_change(
            &config,
            back,
            RetentionChange {
                days: Some(14),
                confirmed_archives: None
            }
        )
        .is_err());

        let recent = archive(
            &base,
            "recent-abc123",
            Some(Utc::now() - Duration::days(180)),
        );
        let stale = before
            .archives
            .into_iter()
            .map(|archive| archive.id)
            .collect();
        assert!(apply_change(
            &config,
            back,
            RetentionChange {
                days: Some(14),
                confirmed_archives: Some(stale)
            }
        )
        .is_err());
        let confirmed = preview(&config, back)
            .archives
            .into_iter()
            .map(|archive| archive.id)
            .collect();
        config.retired_retention = apply_change(
            &config,
            back,
            RetentionChange {
                days: Some(14),
                confirmed_archives: Some(confirmed),
            },
        )
        .unwrap();
        let started = config.retired_retention.started_at.unwrap();
        assert!(original.exists() && recent.exists());
        let unconfirmed = archive(&base, "offline-abc123", None);

        let policy = &config.retired_retention;
        let (count, _) = purge_expired(&base, true, policy, started + Duration::days(13)).unwrap();
        assert_eq!(count, 0);
        let (count, _) = purge_expired(&base, true, policy, started + Duration::days(14)).unwrap();
        assert_eq!(count, 2);
        assert!(!original.exists() && !recent.exists());
        assert!(unconfirmed.exists());
    }
}
