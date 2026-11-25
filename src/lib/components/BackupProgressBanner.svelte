<script lang="ts">
  import { RefreshCw, CheckCircle, AlertCircle, X, Zap, Copy, FileCheck } from '@lucide/svelte';
  import type { BackupProgressPayload } from '#lib/types.ts';

  export let progress: BackupProgressPayload;
  export let onClose: () => void;

  $: isBatch = progress.totalRepos > 1;
  $: percentage = progress.totalRepos > 0
    ? Math.min(100, Math.round(((progress.isFinished ? progress.totalRepos : progress.currentIndex - (progress.completed ? 0 : 0.5)) / progress.totalRepos) * 100))
    : 0;

  function formatBytes(bytes: number): string {
    if (bytes === 0) return '0 B';
    const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
    const index = Math.min(sizes.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
    return `${parseFloat((bytes / Math.pow(1024, index)).toFixed(1))} ${sizes[index]}`;
  }
</script>

<div class="progress-banner geek-panel" class:finished={progress.isFinished}>
  <div class="banner-header">
    <div class="title-group">
      {#if progress.isFinished}
        <CheckCircle size={16} class="text-success" />
        <span class="title">{isBatch ? '一括バックアップ完了' : 'バックアップ完了'}</span>
      {:else}
        <RefreshCw size={16} class="spin text-cyan" />
        <span class="title">{isBatch ? `一括バックアップ中 (${progress.currentIndex} / ${progress.totalRepos})` : 'バックアップ中'}</span>
      {/if}
    </div>
    <div class="header-right">
      <div class="stats-group">
        {#if progress.successCount > 0}<span class="stat-tag success"><CheckCircle size={11} /> {progress.successCount} 成功</span>{/if}
        {#if progress.filesSkipped && progress.filesSkipped > 0}<span class="stat-tag skip" title="変更がないためコピーを省略"><Zap size={11} /> {progress.filesSkipped} 件スキップ</span>{/if}
        {#if progress.bytesTransferred && progress.bytesTransferred > 0}<span class="stat-tag bytes" title="今回コピーしたデータ量"><Copy size={11} /> {formatBytes(progress.bytesTransferred)}</span>{/if}
        {#if progress.failedCount > 0}<span class="stat-tag error"><AlertCircle size={11} /> {progress.failedCount} 失敗</span>{/if}
      </div>
      {#if progress.isFinished}<button class="close-btn" on:click={onClose} title="閉じる" aria-label="閉じる"><X size={14} /></button>{/if}
    </div>
  </div>

  <div class="detail-row">
    <span class="repo-name" title={progress.currentRepo}>{progress.currentRepo}</span>
    <span class="step-msg" title={progress.step}>{progress.step}</span>
    <span class="percent-text">{percentage}%</span>
  </div>

  {#if (progress.filesChecked || 0) > 0}
    <div class="file-stats">
      <span><FileCheck size={12} /> 確認 {progress.filesChecked} 件</span>
      <span><Copy size={12} /> コピー {progress.filesCopied || 0} 件</span>
      <span><Zap size={12} /> スキップ {progress.filesSkipped || 0} 件</span>
    </div>
  {/if}

  <div class="progress-bar-track" role="progressbar" aria-valuenow={percentage} aria-valuemin="0" aria-valuemax="100">
    <div class="progress-bar-fill" class:complete={progress.isFinished} style="width: {percentage}%;"></div>
  </div>
</div>

<style>
  .progress-banner { margin-bottom: 12px; padding: 10px 14px; background: var(--bg-surface); border: 1px solid var(--accent-blue); border-radius: var(--radius-md); box-shadow: 0 4px 12px rgba(0,0,0,.4); animation: fadeIn .2s ease-out; flex-shrink: 0; }
  .progress-banner.finished { border-color: var(--accent-green); }
  .banner-header, .detail-row, .header-right, .title-group, .stats-group, .file-stats { display: flex; align-items: center; }
  .banner-header { justify-content: space-between; flex-wrap: wrap; gap: 6px; margin-bottom: 6px; }
  .title-group { gap: 8px; }
  .header-right { gap: 10px; min-width: 0; margin-left: auto; }
  .stats-group { gap: 6px; flex-wrap: wrap; justify-content: flex-end; }
  .title { font-family: var(--font-mono); font-weight: 700; font-size: .88rem; color: var(--text-main); }
  .stat-tag { display: inline-flex; align-items: center; gap: 3px; font-family: var(--font-mono); font-size: .72rem; padding: 1px 6px; border-radius: var(--radius-sm); }
  .stat-tag.success { background: rgba(74,222,128,.15); color: #4ade80; border: 1px solid rgba(74,222,128,.3); }
  .stat-tag.skip { background: rgba(148,163,184,.15); color: #94a3b8; border: 1px solid rgba(148,163,184,.3); }
  .stat-tag.bytes { background: rgba(6,182,212,.15); color: #38bdf8; border: 1px solid rgba(6,182,212,.3); }
  .stat-tag.error { background: rgba(248,113,113,.15); color: #f87171; border: 1px solid rgba(248,113,113,.3); }
  .close-btn { display: flex; align-items: center; padding: 2px; color: var(--text-muted); background: none; border: none; border-radius: var(--radius-sm); cursor: pointer; }
  .close-btn:hover { color: var(--text-main); background: var(--bg-surface-elevated); }
  .detail-row { gap: 8px; margin-bottom: 6px; font-family: var(--font-mono); font-size: .76rem; }
  .repo-name { max-width: 50%; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--accent-cyan); font-weight: 600; }
  .step-msg { flex: 1; color: var(--text-muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .percent-text { color: var(--text-dim); font-weight: 600; }
  .file-stats { flex-wrap: wrap; gap: 6px 12px; margin-bottom: 7px; color: var(--text-dim); font-family: var(--font-mono); font-size: .7rem; }
  .file-stats span { display: inline-flex; align-items: center; gap: 4px; }
  .progress-bar-track { width: 100%; height: 6px; overflow: hidden; position: relative; background: var(--bg-surface-elevated); border: 1px solid var(--border-color); border-radius: 3px; }
  .progress-bar-fill { height: 100%; position: relative; background: linear-gradient(90deg,var(--accent-blue),var(--accent-cyan)); border-radius: 3px; transition: width .3s ease; }
  .progress-bar-fill.complete { background: linear-gradient(90deg,#22c55e,#4ade80); }
  :global(.text-cyan) { color: var(--accent-cyan); }
  :global(.text-success) { color: var(--accent-green); }
  :global(.spin) { animation: spin 1s linear infinite; }
  @keyframes spin { from { transform: rotate(0deg); } to { transform: rotate(360deg); } }
  @keyframes fadeIn { from { opacity: 0; transform: translateY(-4px); } to { opacity: 1; transform: translateY(0); } }
  @media (max-width: 620px) { .banner-header, .detail-row { align-items: flex-start; flex-wrap: wrap; } .header-right { margin-left: auto; } .file-stats { flex-wrap: wrap; gap: 6px 10px; } }
</style>
