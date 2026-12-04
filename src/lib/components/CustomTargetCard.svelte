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
  export let compact: boolean = false;

  $: isCurrentProcessing = activeId === target.id;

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
</script>

<div 
  class="target-card geek-panel" 
  class:compact 
  class:needs-backup={target.needsBackup} 
  class:processing={isCurrentProcessing} 
  class:selected
  class:disabled={!target.enabled}
>
  <div class="card-header">
    <div class="target-title">
      <input 
        type="checkbox" 
        class="target-checkbox"
        checked={selected}
        on:change={() => onToggleSelect && onToggleSelect(target)}
        title="選択"
      />
      <span class="item-icon" class:folder-icon={target.isDirectory}>
      {#if target.isDirectory}
        <Folder size={15} class="type-icon folder" />
      {:else if target.sourcePaths && target.sourcePaths.length > 1}
        <Files size={15} class="type-icon file" />
      {:else}
        <File size={15} class="type-icon file" />
      {/if}
      </span>
      <h3 class="name" title={target.name}>{target.name}</h3>
    </div>

    <div class="badges">
      <span class="badge">{target.isDirectory && target.syncDeletions ? '削除を反映する' : '削除を反映しない'}</span>
      {#if isCurrentProcessing}
        <span class="badge badge-processing" title={activeStep || 'バックアップ中'}>
          <RefreshCw size={10} class="spin" />
          保存中
        </span>
      {:else if !target.enabled}
        <span class="badge badge-disabled">無効</span>
      {:else if target.needsBackup}
        <span class="badge badge-backup-needed">要差分バックアップ</span>
      {:else}
        <span class="badge badge-clean">同期済み</span>
      {/if}

      {#if target.customDestination}
        <span class="badge badge-custom-dest" title={`個別保存先: ${target.customDestination}`}>
          <FolderOpen size={9} />
          <span>個別保存</span>
        </span>
      {/if}

      <span class="category-pill {getCategoryColor(target.category)}" title="カテゴリ">
        <Tag size={9} />
        <span>{getCategoryLabel(target.category)}</span>
      </span>
    </div>
  </div>

  <div class="card-body">
    <div class="meta-row" title={target.sourcePaths && target.sourcePaths.length > 1 ? target.sourcePaths.join('\n') : target.path}>
      {#if target.sourcePaths && target.sourcePaths.length > 1}
        <span class="path-text">{target.sourcePaths[0]} 外 {target.sourcePaths.length - 1}件</span>
      {:else}
        <span class="path-text">{target.path}</span>
      {/if}
    </div>

    {#if target.description}
      <p class="description-text">{target.description}</p>
    {/if}

    <div class="meta-details">
      {#if target.isDirectory}
        <div class="detail-item" title="総検査ファイル数 / 転送サイズ">
          <Database size={10} />
          <span>{target.lastTotalFiles > 0 ? `${target.lastTotalFiles}件 (${formatBytes(target.lastBytesCopied)})` : '未スキャン'}</span>
        </div>
      {:else if target.sourcePaths && target.sourcePaths.length > 1}
        <div class="detail-item" title={target.sourcePaths.map((p, i) => target.sourceNames?.[i] || p).join('\n')}>
          <Files size={10} />
          <span>{target.sourcePaths.length}件のファイル</span>
        </div>
      {:else}
        <div class="detail-item" title="単一ファイル">
          <File size={10} />
          <span>単一ファイル</span>
        </div>
      {/if}

      <div class="detail-item" title="最終バックアップ日時">
        <Clock size={10} />
        <span class="date">
          {target.lastBackup ? new Date(target.lastBackup).toLocaleString('ja-JP', { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' }) : '未保存'}
        </span>
      </div>
    </div>
  </div>

  <div class="card-actions">
    <div class="actions-left">
      <button 
        class="btn-icon-sub" 
        on:click={() => onEdit(target)} 
        title="設定を編集"
      >
        <Edit2 size={12} />
      </button>
      <button 
        class="btn-icon-sub danger" 
        on:click={() => onDelete(target)} 
        title="バックアップ対象から削除"
      >
        <Trash2 size={12} />
      </button>
    </div>

    <div class="actions-right">
      <button 
        class="btn btn-secondary btn-sm" 
        on:click={() => onOpenExplorer(target.path)} 
        title="元の作業フォルダ/ファイルを開く"
      >
        <FolderOpen size={11} />
        <span>開く</span>
      </button>

      {#if target.backupPath || target.customDestination}
        <button 
          class="btn btn-secondary btn-sm" 
          on:click={() => {
            const p = target.backupPath || target.customDestination;
            if (p && onOpenBackupExplorer) onOpenBackupExplorer(p);
          }} 
          title={`バックアップ先を開く: ${target.backupPath || target.customDestination}`}
        >
          <HardDrive size={11} />
          <span>保存先</span>
        </button>
      {/if}

      <button 
        class="btn btn-sm {target.needsBackup ? 'btn-accent' : 'btn-secondary'}"
        on:click={() => onBackup(target)}
        disabled={isBackingUp || (!target.customDestination && !isDriveConnected)}
        title={(!target.customDestination && !isDriveConnected) ? "共通保存先ドライブが未接続です" : (target.needsBackup ? "差分バックアップを実行" : "最新状態（クリックで再差分検査）")}
      >
        <Play size={11} />
        <span>差分保存</span>
      </button>
    </div>
  </div>
</div>

<style>
  :global(.badge-custom-dest) {
    background: rgba(16, 185, 129, 0.12) !important;
    border: 1px solid rgba(16, 185, 129, 0.35) !important;
    color: #34d399 !important;
    font-size: 0.65rem !important;
    display: inline-flex;
    align-items: center;
    gap: 3px;
    padding: 1px 5px;
    border-radius: var(--radius-sm);
  }
  .target-card {
    min-width: 0;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    padding: 16px 17px;
    position: relative;
    background: var(--bg-surface);
    transition: all 0.12s ease;
  }

  .target-card.selected {
    border-color: var(--accent-blue);
    background: rgba(59, 130, 246, 0.04);
  }

  .target-card.disabled {
    opacity: 0.6;
  }

  .target-checkbox {
    cursor: pointer;
    accent-color: var(--lavender);
    order: 1;
    margin-left: auto;
    flex-shrink: 0;
  }

  .target-card.compact {
    padding: 11px 12px;
  }

  .target-card.needs-backup {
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

  .target-title {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 5px;
    overflow: hidden;
  }

  :global(.type-icon.folder) {
    color: var(--accent-amber);
    flex-shrink: 0;
  }

  :global(.type-icon.file) {
    color: #a78bfa;
    flex-shrink: 0;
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

  .badges {
    max-width: 100%;
    display: flex;
    align-items: center;
    gap: 4px;
    flex-wrap: wrap;
  }

  .badge-disabled {
    background: rgba(100, 116, 139, 0.15);
    color: #94a3b8;
    border: 1px solid rgba(100, 116, 139, 0.3);
  }

  .category-pill {
    max-width: 100%;
    display: flex;
    align-items: center;
    gap: 3px;
    font-family: var(--font-mono);
    font-size: 0.66rem;
    padding: 1px 5px;
    border-radius: var(--radius-sm);
    white-space: nowrap;
  }

  .category-pill span {
    overflow: hidden;
    text-overflow: ellipsis;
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
    color: var(--accent-blue);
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

  .card-body {
    margin-bottom: 8px;
  }

  .compact .card-body {
    margin-bottom: 6px;
  }

  .meta-row {
    margin-bottom: 4px;
  }

  .path-text {
    font-size: 0.74rem;
    font-family: var(--font-mono);
    color: var(--accent-blue);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    display: block;
  }

  .compact .path-text {
    font-size: 0.7rem;
  }

  .description-text {
    font-size: 0.72rem;
    color: var(--text-muted);
    margin-bottom: 4px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .meta-details {
    display: flex;
    flex-wrap: wrap;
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

  .card-actions {
    display: flex;
    align-items: center;
    justify-content: space-between;
    border-top: 1px solid var(--border-color);
    padding-top: 10px;
    flex-wrap: wrap;
  }

  .actions-left {
    display: flex;
    align-items: center;
    gap: 4px;
  }

  .actions-right {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 5px;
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
    border-color: rgba(239, 68, 68, 0.3);
  }

  .target-card.processing {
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
