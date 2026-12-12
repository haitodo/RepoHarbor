<script lang="ts">
  import { repoBackupDisplay } from '#lib/backupDisplay.ts';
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

  $: isCurrentProcessing = activeId === repo.id;
  $: githubUrl = getGithubUrl(repo);
  $: backup = repoBackupDisplay(repo);

  function getSyncBadge(status: string) {
    switch (status) {
      case 'Clean':
      case 'RemoteOnly':
      case 'LocalOnly':
      case 'UpToDate':
        return { text: '同期済み', class: 'badge-clean' };
      case 'Modified':
      case 'Untracked':
      case 'BackupNeeded':
        return { text: '要保存', title: '要バックアップ', class: 'badge-backup-needed' };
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
  $: statusTitle = isCurrentProcessing ? (activeStep || 'バックアップ中') : (syncBadge.title ?? syncBadge.text);
  $: sourceLabel = repo.source === 'Both' ? 'ローカル / GitHub' : repo.source === 'Local' ? 'ローカル' : 'GitHub';
  $: nameTitle = [
    repo.owner ? `${repo.owner}/${repo.name}` : repo.name,
    repo.localPath,
    [sourceLabel, gitBadge?.text, repo.isPrivate && '非公開', repo.isFork && 'フォーク', repo.isArchived && 'アーカイブ'].filter(Boolean).join(' · '),
    repo.headSha && `SHA　${repo.headSha}`
  ].filter(Boolean).join('\n');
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

  <td class="col-name" title={nameTitle}>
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

  <td class="col-status" title={statusTitle}>
    {#if isCurrentProcessing}
      <span class="badge badge-processing">
        <RefreshCw size={10} class="spin" />
        保存中
      </span>
    {:else}
      <span class="badge {syncBadge.class}"><span class="cell-text">{syncBadge.text}</span></span>
    {/if}
  </td>

  <td class="col-type" title={gitBadge?.text}>
    {#if gitBadge && repo.localPath}
      <span class="badge {gitBadge.class}"><span class="cell-text">{gitBadge.text}</span></span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-source" title={sourceLabel}>
    {#if repo.source === 'Local'}
      <span class="source-pill"><HardDrive size={10} /><span class="cell-text">ローカル</span></span>
    {:else if repo.source === 'GitHub'}
      <span class="source-pill"><Cloud size={10} /><span class="cell-text">GitHub</span></span>
    {:else}
      <span class="source-pill synced"><HardDrive size={10} /><Cloud size={10} /><span class="cell-text">連携済み</span></span>
    {/if}
  </td>

  <td class="col-path" title={repo.localPath || ''}>
    {#if repo.localPath}
      <span class="path-text">{repo.localPath}</span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-details" title={repo.headSha}>
    {#if repo.headSha}
      <span class="sha-tag"><GitBranch size={10} /><span class="cell-text">{repo.headSha.slice(0, 7)}</span></span>
    {:else}
      <span class="text-dim">-</span>
    {/if}
  </td>

  <td class="col-policy">{repo.syncDeletions ? '反映する' : '反映しない'}</td>
  <td class="col-update" title={repo.localGitStatus === 'Offline' ? 'ローカル（非接続）' : backup.updateTarget}>{backup.updateTarget}</td>
  <td class="col-date">{backup.localSaved ?? '—'}</td>
  <td class="col-date">{backup.mirrorFetched ?? '—'}</td>

  <td class="col-actions">
    <div class="action-buttons">
      <button class="btn-icon" on:click={() => onEditRepo(repo)} disabled={isBackingUp}
        aria-label={repo.name + 'の設定を編集'} title="設定を編集"><Edit2 size={12} /></button>
      {#if repo.localPath}
        <button class="btn btn-secondary btn-xs" on:click={() => repo.localPath && onOpenExplorer(repo.localPath)} aria-label="作業フォルダを開く" title={`作業フォルダを開く\n${repo.localPath}`}>
          <Folder size={11} />
          <span>開く</span>
        </button>
      {/if}

      {#if repo.backupPath}
        <button 
          class="btn btn-secondary btn-xs" 
          on:click={() => repo.backupPath && onOpenBackupExplorer && onOpenBackupExplorer(repo.backupPath)}
          disabled={!isDriveConnected}
          aria-label="バックアップ保存先を開く"
          title={!isDriveConnected ? "保存先ドライブが未接続です" : `バックアップ保存先を開く: ${repo.backupPath}`}
        >
          <HardDrive size={11} />
          <span>保存先</span>
        </button>
      {/if}

      {#if canLink}
        <button class="btn btn-secondary btn-xs" on:click={() => onLinkBackup(repo)} disabled={isBackingUp || !isDriveConnected} aria-label="既存のバックアップを引き継ぐ" title="既存のバックアップを引き継ぐ">
          <Link2 size={12} /><span>引き継ぐ</span>
        </button>
      {/if}

      {#if githubUrl}
        <button class="btn btn-secondary btn-xs" on:click={() => githubUrl && openGithubUrl(githubUrl)} aria-label="GitHubを開く" title="GitHubを開く">
          <ExternalLink size={11} />
          <span>GitHub</span>
        </button>
      {/if}

      <button 
        class="btn btn-xs save-action {repo.needsBackup ? 'btn-accent' : 'btn-secondary'}"
        aria-label="バックアップ"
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

  .repo-row.processing {
    background: rgba(56, 189, 248, 0.08);
  }

</style>

