use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn default_view_mode() -> String {
    "grid".to_string()
}

fn default_category() -> String {
    "Documents".to_string()
}

fn default_true() -> bool {
    true
}

/// ユーザーが登録した任意のファイル・フォルダのバックアップ対象
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomBackupTarget {
    pub id: String,
    pub name: String,
    pub path: String,
    pub is_directory: bool,
    #[serde(default)]
    pub sync_deletions: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_scope: Option<String>,
    #[serde(default = "default_category")]
    pub category: String, // "Documents", "Configs", "Projects", "Media", "Other", etc.
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub custom_excludes: Vec<String>,
    #[serde(default)]
    pub last_backup: Option<String>,
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub last_copied_files: usize,
    #[serde(default)]
    pub last_total_files: usize,
    #[serde(default)]
    pub last_bytes_copied: u64,
    #[serde(default)]
    pub needs_backup: bool,
    #[serde(default)]
    pub backup_path: Option<String>,
    #[serde(default)]
    pub custom_destination: Option<String>,
    /// 複数ファイル対象の入力パス（未設定の場合は従来の path を使用）
    #[serde(default)]
    pub source_paths: Vec<String>,
    /// source_paths と同じ順序の保存ファイル名
    #[serde(default)]
    pub source_names: Vec<String>,
    /// 複数ファイルをまとめる保存先フォルダ名
    #[serde(default)]
    pub destination_folder: Option<String>,
}

impl CustomBackupTarget {
    fn saved_file_name<'a>(&'a self, index: usize, source: &'a Path) -> &'a str {
        self.source_names
            .get(index)
            .filter(|s| !s.trim().is_empty())
            .map(String::as_str)
            .or_else(|| source.file_name()?.to_str())
            .unwrap_or("")
    }

    pub(crate) fn source_files(&self) -> impl Iterator<Item = (&Path, &str)> {
        let paths = if self.source_paths.is_empty() {
            std::slice::from_ref(&self.path)
        } else {
            &self.source_paths
        };
        paths.iter().enumerate().map(|(index, source)| {
            let source = Path::new(source);
            (source, self.saved_file_name(index, source))
        })
    }

    pub(crate) fn backup_item_path(&self, directory: PathBuf) -> PathBuf {
        if self.is_directory || !self.source_paths.is_empty() {
            directory
        } else {
            directory.join(self.saved_file_name(0, Path::new(&self.path)))
        }
    }
}

/// ファイル追加時に取得するファイル情報
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileInfo {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub exists: bool,
    pub is_dir: bool,
    pub last_modified: Option<String>,
}

/// アプリケーション全体の共有設定
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    /// ローカルGitリポジトリを探索するディレクトリパス一覧
    pub scan_paths: Vec<String>,
    /// バックアップ保存先のルートディレクトリパス (例: E:\Backup)
    pub backup_destination: String,
    /// GitHub API 認証用 Personal Access Token (任意)
    pub github_token: Option<String>,
    /// フォークされたリポジトリを除外するかどうか
    pub exclude_forks: bool,
    /// アーカイブされたリポジトリを除外するかどうか
    pub exclude_archived: bool,
    /// ファイル/フォルダコピー時に追加で除外する Glob パターン一覧
    pub custom_exclude_patterns: Vec<String>,
    #[serde(default)]
    pub compare_file_contents: bool,
    /// 前回選択した表示モード (grid | compact | table)
    #[serde(default = "default_view_mode")]
    pub view_mode: String,
    /// 登録済みのカスタムファイル・フォルダ対象一覧
    #[serde(default)]
    pub custom_targets: Vec<CustomBackupTarget>,
    #[serde(default)]
    pub repo_backup_policies: HashMap<String, RepoBackupPolicy>,
    #[serde(default)]
    pub retired_retention: crate::retention::RetentionPolicy,
    /// ユーザーが定義・編集したカテゴリ一覧
    #[serde(default = "default_user_categories")]
    pub user_categories: Vec<String>,
}

fn default_user_categories() -> Vec<String> {
    vec![
        "ドキュメント".to_string(),
        "設定・環境".to_string(),
        "プロジェクト".to_string(),
        "メディア".to_string(),
        "その他".to_string(),
    ]
}

impl Default for AppConfig {
    fn default() -> Self {
        // 一般的なローカルリポジトリ探索パスの初期候補
        let mut default_paths = Vec::new();
        if let Some(home) = dirs_next_home() {
            default_paths.push(format!("{}/Projects", home));
            default_paths.push(format!("{}/Development", home));
            default_paths.push(format!("{}/source/repos", home));
            default_paths.push(format!("{}/Code", home));
        }
        default_paths.push("D:\\Projects".to_string());
        default_paths.push("C:\\Projects".to_string());

        Self {
            scan_paths: default_paths,
            backup_destination: "".to_string(),
            github_token: None,
            exclude_forks: false,
            exclude_archived: false,
            compare_file_contents: false,
            custom_exclude_patterns: vec![
                "node_modules/**".to_string(),
                "target/**".to_string(),
                ".git/**".to_string(),
                "dist/**".to_string(),
                "build/**".to_string(),
                ".next/**".to_string(),
                "vendor/**".to_string(),
            ],
            view_mode: "grid".to_string(),
            custom_targets: Vec::new(),
            repo_backup_policies: HashMap::new(),
            retired_retention: Default::default(),
            user_categories: default_user_categories(),
        }
    }
}

/// ユーザーのホームディレクトリ取得ユーティリティ
fn dirs_next_home() -> Option<String> {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
}

/// GitHub API / CLI から取得するリポジトリ情報
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubRepo {
    pub name: String,
    pub owner: String,
    pub clone_url: String,
    pub ssh_url: String,
    pub default_branch: String,
    pub is_private: bool,
    pub is_archived: bool,
    pub is_fork: bool,
    pub updated_at: String,
    pub visibility: String,
}

/// ローカル探査で発見されたGitリポジトリの情報
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRepo {
    pub name: String,
    pub path: String,
    pub remote_url: Option<String>,
    pub head_sha: Option<String>,
    pub current_branch: Option<String>,
    pub git_status_summary: String, // "Clean", "Modified", "Untracked", "Offline", "ScanError", etc.
    pub has_untracked: bool,
    pub is_dirty: bool,
    pub last_modified: Option<String>,
    #[serde(default)]
    pub worktree_version: Option<String>,
    #[serde(default)]
    pub refs_version: Option<String>,
}

/// 同期/バックアップ状態の列挙型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RepoSyncStatus {
    Clean,
    Modified,
    Untracked,
    RemoteOnly,
    LocalOnly,
    BackupNeeded,
    UpToDate,
}

/// リポジトリのソース種別
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SourceType {
    Local,
    GitHub,
    Both,
}

/// 画面および照合システムで扱う統合リポジトリモデル
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchedRepo {
    pub id: String,
    #[serde(default = "default_true")]
    pub sync_deletions: bool,
    #[serde(default)]
    pub sync_revision: Option<String>,
    pub name: String,
    pub owner: Option<String>,
    pub local_path: Option<String>,
    pub remote_url: Option<String>,
    pub status: RepoSyncStatus,
    pub source: SourceType,
    pub head_sha: Option<String>,
    pub last_backup: Option<String>,
    pub local_last_backup: Option<String>,
    pub github_mirror_last_fetched: Option<String>,
    pub is_private: bool,
    pub is_archived: bool,
    pub is_fork: bool,
    pub needs_backup: bool,
    pub local_git_status: Option<String>,
    /// バックアップ先の実在パス (Repositories/<name> または GitMirror/<name>.bundle/.git)
    pub backup_path: Option<String>,
    /// 保存先に記録されたローカル作業コピーの固定フォルダ名。
    #[serde(default)]
    pub backup_folder: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoBackupPolicy {
    pub sync_deletions: bool,
    pub revision: String,
}

impl MatchedRepo {
    pub fn set_needs_backup(&mut self, needed: bool) {
        self.needs_backup = needed;
        self.status = if needed {
            RepoSyncStatus::BackupNeeded
        } else {
            match self.source {
                SourceType::GitHub => RepoSyncStatus::RemoteOnly,
                SourceType::Both => RepoSyncStatus::UpToDate,
                SourceType::Local => RepoSyncStatus::LocalOnly,
            }
        };
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingBackup {
    pub state_key: String,
    pub folder: String,
    pub previous_path: Option<String>,
    pub github_repo: Option<String>,
    pub last_backup: Option<String>,
    pub suggested_for: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BackupChoice {
    New,
    Existing { folder: String, state_key: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryList {
    pub repos: Vec<MatchedRepo>,
    pub available_backups: Vec<ExistingBackup>,
}

/// `backup_state.json` に記録するリポジトリごとのバックアップ状態
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackupStateEntry {
    pub head: Option<String>,
    pub last_backup: Option<String>,
    pub source: String,
    pub bundle: Option<String>,
    pub repo_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub worktree_version: Option<String>,
    #[serde(default)]
    pub refs_version: Option<String>,
    #[serde(default)]
    pub excludes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_scope: Option<String>,
}

/// `backup_state.json` 全体のデータ構造
pub type BackupStateMap = HashMap<String, BackupStateEntry>;

/// バックアップ実行結果のサマリー
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackupResult {
    pub repo_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_repo: Option<LocalRepo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_repo: Option<MatchedRepo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_target: Option<CustomBackupTarget>,
    #[serde(default)]
    pub overlaps_invalidated: bool,
    pub success: bool,
    pub skipped: bool,
    #[serde(default)]
    pub cancelled: bool,
    pub message: String,
    pub source_files_copied: usize,
    #[serde(default)]
    pub retired_entries: usize,
    #[serde(default)]
    pub expired_retirements: usize,
    pub bundle_created: bool,
    pub timestamp: String,
    #[serde(default)]
    pub target_type: String, // "GitRepo" | "CustomTarget"
    #[serde(default)]
    pub files_checked: usize,
    #[serde(default)]
    pub files_skipped: usize,
    #[serde(default)]
    pub bytes_transferred: u64,
}

impl BackupProgressPayload {
    pub fn record(&mut self, result: &BackupResult) {
        if result.skipped || result.cancelled {
            self.skipped_count += 1;
        } else if result.success {
            self.success_count += 1;
        } else {
            self.failed_count += 1;
        }
        self.files_checked += result.files_checked;
        self.files_skipped += result.files_skipped;
        self.files_copied += result.source_files_copied;
        self.bytes_transferred += result.bytes_transferred;
    }
}

/// バックアップ進行状況通知用データ構造
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackupProgressPayload {
    pub current_repo: String,
    pub current_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed: Option<BackupResult>,
    pub current_index: usize,
    pub total_repos: usize,
    pub step: String,
    pub is_finished: bool,
    pub success_count: usize,
    pub failed_count: usize,
    pub skipped_count: usize,
    #[serde(default)]
    pub files_checked: usize,
    #[serde(default)]
    pub files_skipped: usize,
    #[serde(default)]
    pub files_copied: usize,
    #[serde(default)]
    pub bytes_transferred: u64,
}
