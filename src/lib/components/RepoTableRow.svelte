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

<tr class="repo-row" class:needs-backup={repo.needsBackup}>
  <td class="col-status">
    <span class="badge {badge.class}">{badge.text}</span>
  </td>

  <td class="col-name">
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

  <td class="col-source">
    {#if repo.source === 'Local'}
      <span class="source-pill" title="ローカル環境のみ"><HardDrive size={10} /> ローカル</span>
    {:else if repo.source === 'GitHub'}
      <span class="source-pill" title="GitHubのみ"><Cloud size={10} /> GitHub</span>
    {:else}
      <span class="source-pill synced" title="ローカル & GitHub連携済み"><HardDrive size={10} /><Cloud size={10} /> 連携済み</span>
    {/if}
  </td>

  <td class="col-path" title={repo.localPath || ''}>
    {#if repo.localPath}
      <span class="path-text">{repo.localPath}</span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-sha">
    {#if repo.headSha}
      <span class="sha-tag"><GitBranch size={10} /> {repo.headSha.slice(0, 7)}</span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-backup">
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
        <button class="btn btn-secondary btn-xs" on:click={() => repo.localPath && onOpenExplorer(repo.localPath)} title="フォルダを開く">
          <Folder size={11} />
          <span>開く</span>
        </button>
      {/if}

      {#if repo.remoteUrl}
        <button class="btn btn-secondary btn-xs" on:click={openGithub} title="GitHubを開く">
          <ExternalLink size={11} />
          <span>GitHub</span>
        </button>
      {/if}

      <button 
        class="btn btn-xs {repo.needsBackup ? 'btn-accent' : 'btn-secondary'}"
        on:click={() => onBackup(repo)}
        disabled={isBackingUp}
        title="バックアップ実行"
      >
        <Play size={11} />
        <span>バックアップ</span>
      </button>
    </div>
  </td>
</tr>

<style>
  .repo-row.needs-backup {
    background: rgba(168, 85, 247, 0.04);
  }

  .repo-name-box {
    display: flex;
    align-items: center;
    gap: 4px;
  }

  .repo-name {
    font-weight: 600;
    color: var(--text-main);
  }

  .repo-owner {
    color: var(--text-dim);
    font-size: 0.72rem;
  }

  .icons {
    display: inline-flex;
    gap: 3px;
    color: var(--text-dim);
    margin-left: 2px;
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
  }

  .path-text {
    color: #38bdf8;
    max-width: 280px;
    display: inline-block;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .text-dim {
    color: var(--text-dim);
  }

  .sha-tag {
    color: var(--accent-amber);
    display: inline-flex;
    align-items: center;
    gap: 3px;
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
  }

  .btn-xs {
    padding: 2px 6px;
    font-size: 0.7rem;
  }
</style>
