<script lang="ts">
  import { 
    Folder, 
    Lock, 
    GitFork, 
    Archive, 
    HardDrive, 
    Cloud, 
    GitBranch, 
    Clock, 
    ExternalLink,
    Play,
    RefreshCw,
    Link2
  } from '@lucide/svelte';
  import { getGithubUrl, openGithubUrl } from '#lib/utils.ts';
  import type { MatchedRepo } from '#lib/types.ts';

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
  export let activeStep: string | null = null;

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
      default: return { text: gitStatus, class: 'badge-git-clean' };
    }
  }

  $: syncBadge = getSyncBadge(repo.status);
  $: gitBadge = getGitBadge(repo.localGitStatus);
</script>

<tr class="repo-row" class:needs-backup={repo.needsBackup} class:processing={isCurrentProcessing} class:selected>
  <td class="col-select">
    <input 
      type="checkbox" 
      class="row-checkbox"
      checked={selected}
      on:change={() => onToggleSelect && onToggleSelect(repo)}
      title="選択"
    />
  </td>

  <td class="col-status" data-label="同期ステータス">
    {#if isCurrentProcessing}
      <span class="badge badge-processing" title={activeStep || 'バックアップ中'}>
        <RefreshCw size={10} class="spin" />
        保存中
      </span>
    {:else}
      <span class="badge {syncBadge.class}">{syncBadge.text}</span>
    {/if}
  </td>

  <td class="col-git-status" data-label="Git の状態">
    {#if gitBadge && repo.localPath}
      <span class="badge {gitBadge.class}">{gitBadge.text}</span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-name" title={repo.owner ? repo.name + ' / ' + repo.owner : repo.name}>
    <div class="repo-name-box">
      <span class="repo-name">{repo.name}</span>
      {#if repo.owner}
        <span class="repo-owner">/{repo.owner}</span>
      {/if}

      <span class="icons">
        {#if repo.isPrivate}<span title="Private Repository"><Lock size={10} /></span>{/if}
        {#if repo.isFork}<span title="Forked Repository"><GitFork size={10} /></span>{/if}
        {#if repo.isArchived}<span title="Archived Repository"><Archive size={10} /></span>{/if}
      </span>
    </div>
  </td>

  <td class="col-source" data-label="ソース">
    {#if repo.source === 'Local'}
      <span class="source-pill" title="ローカル環境のみ"><HardDrive size={10} /> ローカル</span>
    {:else if repo.source === 'GitHub'}
      <span class="source-pill" title="GitHubのみ"><Cloud size={10} /> GitHub</span>
    {:else}
      <span class="source-pill synced" title="ローカル & GitHub連携済み"><HardDrive size={10} /><Cloud size={10} /> 連携済み</span>
    {/if}
  </td>

  <td class="col-path" data-label="パス" title={repo.localPath || ''}>
    {#if repo.localPath}
      <span class="path-text">{repo.localPath}</span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-sha" data-label="SHA" title={repo.headSha}>
    {#if repo.headSha}
      <span class="sha-tag"><GitBranch size={10} /> {repo.headSha.slice(0, 7)}</span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-backup" data-label="最終バックアップ">
    <span class="date-text">
      {#if repo.lastBackup}
        <Clock size={10} /> {new Date(repo.lastBackup).toLocaleString('ja-JP', { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' })}
      {:else}
        未保存
      {/if}
    </span>
  </td>

  <td class="col-actions">
    <div class="action-buttons">
      {#if repo.localPath}
        <button class="btn btn-secondary btn-xs" on:click={() => repo.localPath && onOpenExplorer(repo.localPath)} title="ローカル作業フォルダを開く">
          <Folder size={11} />
          <span>開く</span>
        </button>
      {/if}

      {#if repo.backupPath}
        <button 
          class="btn btn-secondary btn-xs" 
          on:click={() => repo.backupPath && onOpenBackupExplorer && onOpenBackupExplorer(repo.backupPath)}
          disabled={!isDriveConnected}
          title={!isDriveConnected ? "保存先ドライブが未接続です" : `バックアップ保存先を開く: ${repo.backupPath}`}
        >
          <HardDrive size={11} />
          <span>保存先</span>
        </button>
      {/if}

      {#if canLink}
        <button class="btn btn-secondary btn-xs" on:click={() => onLinkBackup(repo)} disabled={isBackingUp || !isDriveConnected} title="既存のバックアップを引き継ぐ">
          <Link2 size={12} /><span>引き継ぐ</span>
        </button>
      {/if}

      {#if githubUrl}
        <button class="btn btn-secondary btn-xs" on:click={() => githubUrl && openGithubUrl(githubUrl)} title="GitHubを開く">
          <ExternalLink size={11} />
          <span>GitHub</span>
        </button>
      {/if}

      <button 
        class="btn btn-xs {repo.needsBackup ? 'btn-accent' : 'btn-secondary'}"
        on:click={() => onBackup(repo)}
        disabled={isBackingUp || !isDriveConnected}
        title={!isDriveConnected ? "保存先ドライブが未接続です" : (repo.needsBackup ? "バックアップ実行" : "最新状態（クリックで再バックアップ確認）")}
      >
        <Play size={11} />
        <span>バックアップ</span>
      </button>
    </div>
  </td>
</tr>

<style>
  .repo-row {
    white-space: nowrap;
  }

  .repo-row.selected {
    background: rgba(59, 130, 246, 0.08);
  }

  .col-select {
    width: 32px;
    text-align: center;
    padding: 6px 8px;
  }

  .row-checkbox {
    cursor: pointer;
    accent-color: #2563eb;
    vertical-align: middle;
  }

  .repo-row.needs-backup {
    background: rgba(168, 85, 247, 0.04);
  }

  .repo-name-box {
    display: flex;
    align-items: center;
    gap: 4px;
    white-space: nowrap;
  }

  .repo-name {
    font-weight: 600;
    color: var(--text-main);
    white-space: nowrap;
  }

  .repo-owner {
    color: var(--text-dim);
    font-size: 0.72rem;
    white-space: nowrap;
  }

  .icons {
    display: inline-flex;
    gap: 3px;
    color: var(--text-dim);
    margin-left: 2px;
    white-space: nowrap;
  }

  .source-pill {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font-size: 0.7rem;
    color: var(--text-muted);
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    padding: 1px 5px;
    border-radius: var(--radius-sm);
    white-space: nowrap;
  }

  .path-text {
    color: #38bdf8;
    max-width: 100%;
    display: inline-block;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    vertical-align: middle;
  }

  .text-dim {
    color: var(--text-dim);
  }

  .sha-tag {
    color: var(--accent-amber);
    display: inline-flex;
    align-items: center;
    gap: 3px;
    white-space: nowrap;
  }

  .date-text {
    color: var(--text-muted);
    display: inline-flex;
    align-items: center;
    gap: 3px;
    white-space: nowrap;
  }

  .action-buttons {
    display: flex;
    align-items: center;
    gap: 4px;
    justify-content: flex-end;
    white-space: nowrap;
    flex-wrap: wrap;
  }

  .repo-row.processing {
    background: rgba(56, 189, 248, 0.08);
  }

  .btn-xs {
    padding: 2px 6px;
    font-size: 0.7rem;
  }
</style>

