<script lang="ts">
  import { 
    Folder, 
    File, 
    Files,
    Clock, 
    Play, 
    RefreshCw, 
    Tag, 
    Edit2, 
    Trash2, 
    FolderOpen, 
    HardDrive,
    Database
  } from '@lucide/svelte';
  import type { CustomBackupTarget } from '#lib/types.ts';

  export let target: CustomBackupTarget;
  export let onBackup: (target: CustomBackupTarget) => void;
  export let onOpenExplorer: (path: string) => void;
  export let onOpenBackupExplorer: ((path: string) => void) | undefined = undefined;
  export let onEdit: (target: CustomBackupTarget) => void;
  export let onDelete: (target: CustomBackupTarget) => void;
  export let selected: boolean = false;
  export let onToggleSelect: ((target: CustomBackupTarget) => void) | undefined = undefined;
  export let isBackingUp: boolean = false;
  export let isDriveConnected: boolean = true;
  export let activeId: string | null = null;
  export let activeStep: string | null = null;

  $: isCurrentProcessing = activeId === target.id;
  $: statusTitle = isCurrentProcessing ? (activeStep || 'バックアップ中')
    : !target.enabled ? '無効'
    : target.needsBackup ? '要差分保存' : '同期済み';

  function formatBytes(bytes: number): string {
    if (bytes === 0) return '0 B';
    const k = 1024;
    const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
    const i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
  }

  function getCategoryColor(cat: string): string {
    switch (cat) {
      case 'Documents': return 'cat-blue';
      case 'Configs': return 'cat-amber';
      case 'Projects': return 'cat-cyan';
      case 'Media': return 'cat-purple';
      default: return 'cat-gray';
    }
  }

  function getCategoryLabel(cat: string): string {
    switch (cat) {
      case 'Documents': return 'ドキュメント';
      case 'Configs': return '設定・環境';
      case 'Projects': return 'プロジェクト';
      case 'Media': return 'メディア';
      case 'Other': return 'その他';
      default: return cat;
    }
  }

  $: fileCount = target.sourcePaths?.length ?? 0;
  $: typeLabel = target.isDirectory ? 'フォルダ' : fileCount > 1 ? `ファイル (${fileCount})` : 'ファイル';
  $: statsLabel = target.isDirectory
    ? (target.lastTotalFiles > 0 ? `${target.lastTotalFiles}件 (${formatBytes(target.lastBytesCopied)})` : '-')
    : (fileCount > 1 ? `${fileCount}ファイル` : '単一ファイル');
  $: paths = target.sourcePaths?.length ? target.sourcePaths.join('\n') : target.path;
  $: categoryLabel = getCategoryLabel(target.category);
  $: savedAt = target.lastBackup ? new Date(target.lastBackup).toLocaleString('ja-JP') : '未保存';
  $: nameTitle = [
    target.name, target.description, paths,
    [typeLabel, categoryLabel, statsLabel].join(' · '),
    target.customDestination && `個別保存先　${target.customDestination}`,
    `最終保存　${savedAt}`
  ].filter(Boolean).join('\n');
</script>

<tr 
  class="target-row" 
  class:needs-backup={target.needsBackup} 
  class:processing={isCurrentProcessing} 
  class:selected
  class:disabled={!target.enabled}
>
  <td class="col-select">
    <input 
      type="checkbox" 
      class="row-checkbox"
      checked={selected}
      on:change={() => onToggleSelect && onToggleSelect(target)}
      title="選択"
    />
  </td>

  <td class="col-status" title={statusTitle}>
    {#if isCurrentProcessing}
      <span class="badge badge-processing">
        <RefreshCw size={10} class="spin" />
        保存中
      </span>
    {:else if !target.enabled}
      <span class="badge badge-disabled">無効</span>
    {:else if target.needsBackup}
      <span class="badge badge-backup-needed">要保存</span>
    {:else}
      <span class="badge badge-clean">同期済み</span>
    {/if}
  </td>

  <td class="col-type" title={typeLabel}>
    <span class="type-pill">
      {#if target.isDirectory}
        <Folder size={11} class="type-icon folder" />
      {:else if fileCount > 1}
        <Files size={11} class="type-icon file" />
      {:else}
        <File size={11} class="type-icon file" />
      {/if}
      <span class="cell-text">{typeLabel}</span>
    </span>
  </td>

  <td class="col-name" title={nameTitle}>
    <div class="target-name-box">
      <span class="target-name">{target.name}</span>
      {#if target.description}
        <span class="target-desc" title={target.description}>({target.description})</span>
      {/if}
    </div>
  </td>

  <td class="col-source" title={categoryLabel}>
    <span class="category-pill {getCategoryColor(target.category)}">
      <Tag size={9} />
      <span class="cell-text">{categoryLabel}</span>
    </span>
    {#if target.customDestination}
      <span class="badge-custom-dest-tag" title={`個別保存先: ${target.customDestination}`}>
        <FolderOpen size={8} /> 個別
      </span>
    {/if}
  </td>

  <td class="col-path" title={paths}>
    {#if target.sourcePaths && target.sourcePaths.length > 1}
      <span class="path-text">{target.sourcePaths[0]} 外 {target.sourcePaths.length - 1}件</span>
    {:else}
      <span class="path-text">{target.path}</span>
    {/if}
  </td>

  <td class="col-details" title={statsLabel}>
    <span class="stat-tag">
      {#if target.isDirectory}
        <Database size={10} />
      {:else if fileCount > 1}
        <Files size={10} />
      {:else}
        <File size={10} />
      {/if}
      <span class="cell-text">{statsLabel}</span>
    </span>
  </td>

  <td class="col-backup" title={savedAt}>
    <span class="date-text">
      {#if target.lastBackup}
        <Clock size={10} /><span class="cell-text">{new Date(target.lastBackup).toLocaleString('ja-JP', { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' })}</span>
      {:else}
        未保存
      {/if}
    </span>
  </td>

  <td class="col-actions">
    <div class="action-buttons">
      <button 
        class="btn-icon-sub" 
        on:click={() => onEdit(target)} 
        aria-label="編集"
        title="編集"
      >
        <Edit2 size={11} />
      </button>

      <button 
        class="btn-icon-sub danger" 
        on:click={() => onDelete(target)} 
        aria-label="削除"
        title="削除"
      >
        <Trash2 size={11} />
      </button>

      <button class="btn btn-secondary btn-xs" on:click={() => onOpenExplorer(target.path)} aria-label="元のフォルダ・ファイルを開く" title={`元のフォルダ・ファイルを開く\n${target.path}`}>
        <FolderOpen size={11} />
        <span>開く</span>
      </button>

      {#if target.backupPath || target.customDestination}
        <button 
          class="btn btn-secondary btn-xs" 
          on:click={() => {
            const p = target.backupPath || target.customDestination;
            if (p && onOpenBackupExplorer) onOpenBackupExplorer(p);
          }}
          title={`バックアップ先を開く: ${target.backupPath || target.customDestination}`}
          aria-label="バックアップ先を開く"
        >
          <HardDrive size={11} />
          <span>保存先</span>
        </button>
      {/if}

      <button 
        class="btn btn-xs save-action {target.needsBackup ? 'btn-accent' : 'btn-secondary'}"
        aria-label="差分保存"
        on:click={() => onBackup(target)}
        disabled={isBackingUp || (!target.customDestination && !isDriveConnected)}
        title={(!target.customDestination && !isDriveConnected) ? "共通保存先ドライブが未接続です" : (target.needsBackup ? "差分バックアップを実行" : "最新状態（クリックで再差分検査）")}
      >
        <Play size={11} />
        <span>差分保存</span>
      </button>
    </div>
  </td>
</tr>

<style>
  .target-row {
    white-space: nowrap;
  }

  .target-row.selected {
    background: rgba(59, 130, 246, 0.08);
  }

  .target-row.disabled {
    opacity: 0.55;
  }

  .row-checkbox {
    cursor: pointer;
    accent-color: #2563eb;
    vertical-align: middle;
  }

  .target-row.needs-backup {
    background: rgba(245, 158, 11, 0.04);
  }

  .target-name-box {
    display: flex;
    align-items: center;
    gap: 6px;
    white-space: nowrap;
  }

  .target-name {
    font-weight: 600;
    color: var(--text-main);
  }

  .target-desc {
    font-size: 0.72rem;
    color: var(--text-dim);
  }

  .type-pill {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font-size: 0.7rem;
    color: var(--text-muted);
  }

  :global(.type-icon.folder) {
    color: #38bdf8;
  }

  :global(.type-icon.file) {
    color: #a78bfa;
  }

  .category-pill {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font-size: 0.68rem;
    padding: 1px 5px;
    border-radius: var(--radius-sm);
  }

  .badge-custom-dest-tag {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: 0.64rem;
    padding: 1px 4px;
    border-radius: var(--radius-sm);
    background: rgba(16, 185, 129, 0.12);
    border: 1px solid rgba(16, 185, 129, 0.35);
    color: #34d399;
    margin-left: 3px;
  }

  .cat-blue {
    background: rgba(59, 130, 246, 0.12);
    border: 1px solid rgba(59, 130, 246, 0.3);
    color: #60a5fa;
  }

  .cat-amber {
    background: rgba(245, 158, 11, 0.12);
    border: 1px solid rgba(245, 158, 11, 0.3);
    color: #fbbf24;
  }

  .cat-cyan {
    background: rgba(6, 182, 212, 0.12);
    border: 1px solid rgba(6, 182, 212, 0.3);
    color: #38bdf8;
  }

  .cat-purple {
    background: rgba(168, 85, 247, 0.12);
    border: 1px solid rgba(168, 85, 247, 0.3);
    color: #c084fc;
  }

  .cat-gray {
    background: rgba(148, 163, 184, 0.1);
    border: 1px solid rgba(148, 163, 184, 0.25);
    color: #cbd5e1;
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

  .stat-tag {
    color: var(--accent-cyan);
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }

  .date-text {
    color: var(--text-muted);
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }

  .btn-icon-sub {
    background: transparent;
    border: 1px solid transparent;
    padding: 3px;
    border-radius: var(--radius-sm);
    color: var(--text-dim);
    cursor: pointer;
    display: flex;
    align-items: center;
  }

  .btn-icon-sub:hover {
    color: var(--text-main);
    background: var(--bg-surface-elevated);
    border-color: var(--border-color);
  }

  .btn-icon-sub.danger:hover {
    color: #ef4444;
  }

  .target-row.processing {
    background: rgba(56, 189, 248, 0.08);
  }

  .badge-disabled {
    background: rgba(100, 116, 139, 0.15);
    color: #94a3b8;
    border: 1px solid rgba(100, 116, 139, 0.3);
  }

</style>
