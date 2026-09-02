export interface AppConfig {
    scanPaths: string[];
    backupDestination: string;
    githubToken?: string;
    excludeForks: boolean;
    excludeArchived: boolean;
    customExcludePatterns: string[];
    // 表示形式の選択肢 ('grid' | 'compact' | 'table')
    viewMode?: 'grid' | 'compact' | 'table';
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
    success: boolean;
    skipped: boolean;
    message: string;
    sourceFilesCopied: number;
    bundleCreated: boolean;
    timestamp: string;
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
}

