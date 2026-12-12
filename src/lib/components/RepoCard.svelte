<script lang="ts">
  import { 
    Folder, 
    Lock, 
    GitFork, 
    Archive, 
    HardDrive, 
    Cloud, 
    GitBranch, 
    ExternalLink,
    Edit2,
    Play,
    RefreshCw,
    Link2
  } from '@lucide/svelte';
  import { getGithubUrl, openGithubUrl } from '#lib/utils.ts';
  import type { MatchedRepo } from '#lib/types.ts';
  import RepoBackupStatus from './RepoBackupStatus.svelte';

  export let repo: MatchedRepo;
  export let onBackup: (repo: MatchedRepo) => void;
  export let onOpenExplorer: (path: string) => void;
  export let onOpenBackupExplorer: ((path: string) => void) | undefined = undefined;
  export let selected: boolean = false;
  export let onToggleSelect: ((repo: MatchedRepo) => void) | undefined = undefined;
  export let isBackingUp: boolean = false;
  export let isDriveConnected: boolean = true;
  export let activeId: string | null = null;
  export let canLink: boolean;
  export let onLinkBackup: (repo: MatchedRepo) => void;
  export let onEditRepo: (repo: MatchedRepo) => void;
  export let activeStep: string | null = null;
  export let compact: boolean = false;

  $: isCurrentProcessing = activeId === repo.id;
  $: githubUrl = getGithubUrl(repo);


  function getSyncBadge(status: string) {
    switch (status) {
      case 'Clean': return { text: '同期済み', class: 'badge-clean' };
      case 'Modified': return { text: '要バックアップ', class: 'badge-backup-needed' };
      case 'Untracked': return { text: '要バックアップ', class: 'badge-backup-needed' };
      case 'RemoteOnly': return { text: '同期済み', class: 'badge-clean' };
      case 'LocalOnly': return { text: '同期済み', class: 'badge-clean' };
      case 'BackupNeeded': return { text: '要バックアップ', class: 'badge-backup-needed' };
      case 'UpToDate': return { text: '同期済み', class: 'badge-clean' };
      case 'Offline': return { text: 'ドライブ非接続', class: 'badge-untracked' };
      default: return { text: status, class: 'badge-clean' };
    }
  }

  function getGitBadge(gitStatus: string | undefined) {
    if (!gitStatus) return null;
    switch (gitStatus) {
      case 'Clean': return { text: '変更なし', class: 'badge-git-clean' };
      case 'Modified': return { text: '未コミット', class: 'badge-modified' };
      case 'Untracked': return { text: '未追跡', class: 'badge-untracked' };
      case 'Modified & Untracked': return { text: '未コミット・未追跡', class: 'badge-modified' };
      case 'Offline': return { text: '非接続', class: 'badge-git-clean' };
      case 'ScanError': return { text: 'スキャン失敗', class: 'badge-modified' };
      default: return { text: gitStatus, class: 'badge-git-clean' };
    }
  }

  $: syncBadge = getSyncBadge(repo.status);
  $: gitBadge = getGitBadge(repo.localGitStatus);
</script>

<div class="repo-card geek-panel" class:compact class:needs-backup={repo.needsBackup} class:processing={isCurrentProcessing} class:selected>
  <div class="card-header">
    <div class="repo-title">
      <input 
        type="checkbox" 
        class="repo-checkbox"
        checked={selected}
        on:change={() => onToggleSelect && onToggleSelect(repo)}
        title="選択"
      />
      <span class="item-icon git-icon"><GitBranch size={17}/></span>
      <h3 class="name" title={repo.name}>{repo.name}</h3>
      {#if repo.owner}
        <span class="owner" title={repo.owner}>/{repo.owner}</span>
      {/if}
    </div>

    <div class="badges">
      <span class="badge">{repo.syncDeletions ? '削除を反映する' : '削除を反映しない'}</span>
      {#if isCurrentProcessing}
        <span class="badge badge-processing" title={activeStep || 'バックアップ中'}>
          <RefreshCw size={10} class="spin" />
          保存中
        </span>
      {:else}
        <span class="badge {syncBadge.class}">{syncBadge.text}</span>
        {#if gitBadge && repo.localPath}
          <span class="badge {gitBadge.class}">{gitBadge.text}</span>
        {/if}
      {/if}
      
      {#if repo.source === 'Local'}
        <span class="type-pill" title="ローカル環境のみ"><HardDrive size={10} /> ローカル</span>
      {:else if repo.source === 'GitHub'}
        <span class="type-pill" title="GitHubのみ"><Cloud size={10} /> GitHub</span>
      {:else}
        <span class="type-pill synced" title="ローカル & GitHub連携済み"><HardDrive size={10} /><Cloud size={10} /> 連携済み</span>
      {/if}

      {#if repo.isPrivate}
        <span class="icon-pill" title="Private Repository"><Lock size={10} /></span>
      {/if}
      {#if repo.isFork}
        <span class="icon-pill" title="Forked Repository"><GitFork size={10} /></span>
      {/if}
      {#if repo.isArchived}
        <span class="icon-pill" title="Archived Repository"><Archive size={10} /></span>
      {/if}
    </div>
  </div>

  <div class="card-body">
    {#if repo.localPath}
      <div class="meta-row" title={repo.localPath}>
        <Folder size={11} class="meta-icon" />
        <span class="path-text">{repo.localPath}</span>
      </div>
    {/if}

    {#if repo.headSha}
      <div class="meta-details">
        <div class="detail-item">
          <GitBranch size={10} />
          <span class="sha">{repo.headSha.slice(0, 7)}</span>
        </div>
      </div>
    {/if}
    <RepoBackupStatus {repo} />
  </div>

  <div class="card-actions">
    <button class="btn-icon edit-action" disabled={isBackingUp} on:click={() => onEditRepo(repo)}
      aria-label={repo.name + 'の設定を編集'} title="設定を編集"><Edit2 size={13} /></button>
    {#if repo.localPath}
      <button class="btn btn-secondary btn-sm" on:click={() => repo.localPath && onOpenExplorer(repo.localPath)} title="ローカル作業フォルダを開く">
        <Folder size={11} />
        <span>開く</span>
      </button>
    {/if}

    {#if repo.backupPath}
      <button 
        class="btn btn-secondary btn-sm" 
        on:click={() => repo.backupPath && onOpenBackupExplorer && onOpenBackupExplorer(repo.backupPath)} 
        disabled={!isDriveConnected}
        title={!isDriveConnected ? "保存先ドライブが未接続です" : `バックアップ保存先を開く: ${repo.backupPath}`}
      >
        <HardDrive size={11} />
        <span>保存先</span>
      </button>
    {/if}

    {#if canLink}
      <button class="btn btn-secondary btn-sm" on:click={() => onLinkBackup(repo)} disabled={isBackingUp || !isDriveConnected} title="既存のバックアップを引き継ぐ">
        <Link2 size={12} /><span>引き継ぐ</span>
      </button>
    {/if}

    {#if githubUrl}
      <button class="btn btn-secondary btn-sm" on:click={() => githubUrl && openGithubUrl(githubUrl)} title="GitHubを開く">
        <ExternalLink size={11} />
        <span>GitHub</span>
      </button>
    {/if}

    <button 
      class="btn btn-sm {repo.needsBackup ? 'btn-accent' : 'btn-secondary'}"
      on:click={() => onBackup(repo)}
      disabled={isBackingUp || !isDriveConnected}
      title={!isDriveConnected ? "保存先ドライブが未接続です" : (repo.needsBackup ? "バックアップを実行" : "最新状態（クリックで再バックアップ確認）")}
    >
      <Play size={11} />
      <span>バックアップ</span>
    </button>
  </div>
</div>

<style>
  .repo-card {
    min-width: 0;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    padding: 16px 17px;
    position: relative;
    background: var(--bg-surface);
  }

  .repo-card.selected {
    border-color: var(--accent-blue);
    background: rgba(59, 130, 246, 0.04);
  }

  .repo-checkbox {
    cursor: pointer;
    accent-color: var(--lavender);
    order: 1;
    margin-left: auto;
    flex-shrink: 0;
  }

  .repo-card.compact {
    padding: 11px 12px;
  }

  .repo-card.needs-backup {
    border-color: #514654;
  }

  .card-header {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 8px;
    flex-direction: column;
    margin-bottom: 14px;
  }

  .compact .card-header {
    margin-bottom: 6px;
  }

  .repo-title {
    display: flex;
    width: 100%;
    align-items: center;
    gap: 7px;
    overflow: hidden;
  }

  .name {
    font-family: var(--font-sans);
    font-size: 1rem;
    font-weight: 600;
    color: var(--text-main);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .compact .name {
    font-size: 0.82rem;
  }

  .owner {
    max-width: 40%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--font-mono);
    font-size: 0.72rem;
    color: var(--text-dim);
  }

  .badges {
    max-width: 100%;
    display: flex;
    align-items: center;
    gap: 3px;
    flex-wrap: wrap;
  }

  .type-pill {
    display: flex;
    align-items: center;
    gap: 3px;
    font-family: var(--font-mono);
    font-size: 0.66rem;
    padding: 1px 4px;
    border-radius: var(--radius-sm);
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    color: var(--text-muted);
  }

  .icon-pill {
    color: var(--text-dim);
    display: flex;
    align-items: center;
  }

  .card-body {
    margin-bottom: 8px;
  }

  .compact .card-body {
    margin-bottom: 6px;
  }

  .meta-row {
    display: flex;
    align-items: center;
    gap: 4px;
    margin-bottom: 4px;
    color: var(--text-muted);
  }

  :global(.meta-icon) {
    color: var(--text-dim);
  }

  .path-text {
    font-size: 0.74rem;
    font-family: var(--font-mono);
    color: var(--accent-blue);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .compact .path-text {
    font-size: 0.7rem;
  }

  .meta-details {
    display: flex;
    gap: 10px;
    margin-bottom: 4px;
    font-family: var(--font-mono);
    font-size: 0.72rem;
    color: var(--text-dim);
  }

  .detail-item {
    display: flex;
    align-items: center;
    gap: 3px;
  }

  .sha {
    color: var(--text-muted);
  }

  .card-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 5px;
    border-top: 1px solid var(--border-color);
    padding-top: 10px;
    flex-wrap: wrap;
  }

  .edit-action { margin-right: auto; }

  .repo-card.processing {
    border-color: var(--accent-cyan);
    box-shadow: 0 0 10px rgba(56, 189, 248, 0.2);
  }

  :global(.badge-processing) {
    background: rgba(56, 189, 248, 0.15) !important;
    color: #38bdf8 !important;
    border: 1px solid rgba(56, 189, 248, 0.4) !important;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .btn-sm {
    padding: 5px 8px;
    font-size: 0.75rem;
  }
</style>


