export interface CustomBackupTarget {
    id: string;
    name: string;
    path: string;
    isDirectory: boolean;
    category: string;
    description?: string;
    enabled: boolean;
    customExcludes: string[];
    lastBackup?: string;
    lastStatus?: string;
    lastCopiedFiles: number;
    lastTotalFiles: number;
    lastBytesCopied: number;
    needsBackup: boolean;
    backupPath?: string;
    customDestination?: string | null;
    /** 複数ファイル対象で使用する入力ファイル一覧 */
    sourcePaths?: string[];
    /** sourcePaths と同じ順序の保存ファイル名 */
    sourceNames?: string[];
    /** 複数ファイルをまとめるカテゴリ内フォルダ名 */
    destinationFolder?: string;
}

export interface FileInfo {
    path: string;
    name: string;
    size: number;
    exists: boolean;
    isDir: boolean;
    lastModified?: string;
}

export interface AppConfig {
    scanPaths: string[];
    backupDestination: string;
    githubToken?: string;
    excludeForks: boolean;
    excludeArchived: boolean;
    customExcludePatterns: string[];
    // 表示形式の選択肢 ('grid' | 'compact' | 'table')
    viewMode?: 'grid' | 'compact' | 'table';
    customTargets?: CustomBackupTarget[];
    userCategories?: string[];
}

export interface LocalRepo {
    name: string;
    path: string;
    remoteUrl?: string;
    headSha?: string;
    currentBranch?: string;
    gitStatusSummary: string;
    hasUntracked: boolean;
    isDirty: boolean;
    lastModified?: string;
    worktreeVersion?: string | null;
    refsVersion?: string | null;
}

export interface GitHubRepo {
    name: string;
    owner: string;
    cloneUrl: string;
    sshUrl: string;
    defaultBranch: string;
    isPrivate: boolean;
    isArchived: boolean;
    isFork: boolean;
    updatedAt: string;
    visibility: string;
}

export type RepoSyncStatus =
    | 'Clean'
    | 'Modified'
    | 'Untracked'
    | 'RemoteOnly'
    | 'LocalOnly'
    | 'BackupNeeded'
    | 'UpToDate'
    | 'Offline';

export type SourceType = 'Local' | 'GitHub' | 'Both';

export interface MatchedRepo {
    id: string;
    name: string;
    owner?: string;
    localPath?: string;
    remoteUrl?: string;
    status: RepoSyncStatus;
    source: SourceType;
    headSha?: string;
    lastBackup?: string;
    isPrivate: boolean;
    isArchived: boolean;
    isFork: boolean;
    needsBackup: boolean;
    localGitStatus?: string;
    backupPath?: string;
}

export type SortOption =
    | 'name-asc'
    | 'name-desc'
    | 'needs-backup'
    | 'modified'
    | 'backup-desc'
    | 'backup-asc';

export interface BackupResult {
    repoName: string;
    localRepo?: LocalRepo;
    success: boolean;
    skipped: boolean;
    message: string;
    sourceFilesCopied: number;
    bundleCreated: boolean;
    timestamp: string;
    targetType?: string; // "GitRepo" | "CustomTarget"
    filesChecked?: number;
    filesSkipped?: number;
    bytesTransferred?: number;
}

export interface BackupProgressPayload {
    currentRepo: string;
    currentIndex: number;
    totalRepos: number;
    step: string;
    isFinished: boolean;
    successCount: number;
    failedCount: number;
    skippedCount: number;
    filesChecked?: number;
    filesSkipped?: number;
    filesCopied?: number;
    bytesTransferred?: number;
}

export const PRESET_CATEGORIES = [
    { id: 'Git', label: 'Gitリポジトリ' },
    { id: 'Documents', label: 'ドキュメント' },
    { id: 'Configs', label: '設定・環境' },
    { id: 'Projects', label: 'プロジェクト' },
    { id: 'Media', label: 'メディア' },
    { id: 'Other', label: 'その他' },
];

export type LibraryView = 'all' | 'git' | 'custom' | 'needed';

