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
    Play
  } from 'lucide-svelte';
  import type { MatchedRepo } from '$lib/types';

  export let repo: MatchedRepo;
  export let onBackup: (repo: MatchedRepo) => void;
  export let onOpenExplorer: (path: string) => void;
  export let isBackingUp: boolean = false;
  export let compact: boolean = false;

  function openGithub() {
    if (repo.remoteUrl) {
      let url = repo.remoteUrl.trim().replace(/\.git$/, '');
      if (url.startsWith('git@github.com:')) {
        url = 'https://github.com/' + url.replace('git@github.com:', '');
      }
      window.open(url, '_blank');
    }
  }

  function getStatusBadge(status: string) {
    switch (status) {
      case 'Clean': return { text: '変更なし', class: 'badge-clean' };
      case 'Modified': return { text: '未コミット', class: 'badge-modified' };
      case 'Untracked': return { text: '未追跡', class: 'badge-untracked' };
      case 'RemoteOnly': return { text: 'GitHubのみ', class: 'badge-remote' };
      case 'LocalOnly': return { text: 'ローカルのみ', class: 'badge-clean' };
      case 'BackupNeeded': return { text: '要バックアップ', class: 'badge-backup-needed' };
      case 'UpToDate': return { text: '同期済み', class: 'badge-clean' };
      default: return { text: status, class: 'badge-clean' };
    }
  }

  $: badge = getStatusBadge(repo.status);
</script>

<div class="repo-card geek-panel" class:compact class:needs-backup={repo.needsBackup}>
  <div class="card-header">
    <div class="repo-title">
      <h3 class="name">{repo.name}</h3>
      {#if repo.owner}
        <span class="owner">/{repo.owner}</span>
      {/if}
    </div>

    <div class="badges">
      <span class="badge {badge.class}">{badge.text}</span>
      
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

    <div class="meta-details">
      {#if repo.headSha}
        <div class="detail-item">
          <GitBranch size={10} />
          <span class="sha">{repo.headSha.slice(0, 7)}</span>
        </div>
      {/if}

      <div class="detail-item">
        <Clock size={10} />
        <span class="date">
          {repo.lastBackup ? new Date(repo.lastBackup).toLocaleString('ja-JP', { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' }) : '未保存'}
        </span>
      </div>
    </div>
  </div>

  <div class="card-actions">
    {#if repo.localPath}
      <button class="btn btn-secondary btn-sm" on:click={() => repo.localPath && onOpenExplorer(repo.localPath)} title="フォルダを開く">
        <Folder size={11} />
        <span>開く</span>
      </button>
    {/if}

    {#if repo.remoteUrl}
      <button class="btn btn-secondary btn-sm" on:click={openGithub} title="GitHubを開く">
        <ExternalLink size={11} />
        <span>GitHub</span>
      </button>
    {/if}

    <button 
      class="btn btn-sm {repo.needsBackup ? 'btn-accent' : 'btn-secondary'}"
      on:click={() => onBackup(repo)}
      disabled={isBackingUp}
      title="バックアップを実行"
    >
      <Play size={11} />
      <span>バックアップ</span>
    </button>
  </div>
</div>

<style>
  .repo-card {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    padding: 10px 12px;
    position: relative;
    background: var(--bg-surface);
  }

  .repo-card.compact {
    padding: 8px 10px;
  }

  .repo-card.needs-backup {
    border-left: 3px solid var(--accent-purple);
  }

  .card-header {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 6px;
    margin-bottom: 8px;
  }

  .compact .card-header {
    margin-bottom: 6px;
  }

  .repo-title {
    display: flex;
    align-items: baseline;
    gap: 4px;
    overflow: hidden;
  }

  .name {
    font-family: var(--font-mono);
    font-size: 0.88rem;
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
    font-family: var(--font-mono);
    font-size: 0.72rem;
    color: var(--text-dim);
  }

  .badges {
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
    color: #38bdf8;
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
    color: var(--accent-amber);
  }

  .card-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 5px;
    border-top: 1px solid var(--border-color);
    padding-top: 6px;
  }

  .btn-sm {
    padding: 3px 6px;
    font-size: 0.72rem;
  }
</style>

