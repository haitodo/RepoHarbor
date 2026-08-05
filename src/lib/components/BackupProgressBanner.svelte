<script lang="ts">
  import { RefreshCw, CheckCircle, AlertCircle, MinusCircle, X } from 'lucide-svelte';
  import type { BackupProgressPayload } from '$lib/types';

  export let progress: BackupProgressPayload;
  export let onClose: () => void;

  $: isBatch = progress.totalRepos > 1;
  $: percentage = progress.totalRepos > 0 
    ? Math.min(100, Math.round(((progress.isFinished ? progress.totalRepos : (progress.currentIndex - 0.5)) / progress.totalRepos) * 100))
    : 0;
</script>

<div class="progress-banner geek-panel" class:finished={progress.isFinished}>
  <div class="banner-header">
    <div class="title-group">
      {#if progress.isFinished}
        <CheckCircle size={16} class="text-success" />
        <span class="title">
          {isBatch ? '一括バックアップ完了' : 'バックアップ完了'}
        </span>
      {:else}
        <RefreshCw size={16} class="spin text-cyan" />
        <span class="title">
          {isBatch ? `一括バックアップ中 (${progress.currentIndex} / ${progress.totalRepos})` : 'バックアップ処理中'}
        </span>
      {/if}
    </div>

    <div class="header-right">
      {#if isBatch || progress.isFinished}
        <div class="stats-group">
          {#if progress.successCount > 0}
            <span class="stat-tag success"><CheckCircle size={11} /> {progress.successCount} 成功</span>
          {/if}
          {#if progress.skippedCount > 0}
            <span class="stat-tag skip"><MinusCircle size={11} /> {progress.skippedCount} スキップ</span>
          {/if}
          {#if progress.failedCount > 0}
            <span class="stat-tag error"><AlertCircle size={11} /> {progress.failedCount} 失敗</span>
          {/if}
        </div>
      {/if}

      {#if progress.isFinished}
        <button class="close-btn" on:click={onClose} title="閉じる">
          <X size={14} />
        </button>
      {/if}
    </div>
  </div>

  <div class="detail-row">
    <span class="repo-name">{progress.currentRepo}</span>
    <span class="step-msg">{progress.step}</span>
    <span class="percent-text">{percentage}%</span>
  </div>

  <div class="progress-bar-track">
    <div 
      class="progress-bar-fill" 
      class:complete={progress.isFinished}
      style="width: {percentage}%;"
    ></div>
  </div>
</div>

<style>
  .progress-banner {
    margin-bottom: 12px;
    padding: 10px 14px;
    background: var(--bg-surface);
    border: 1px solid var(--accent-blue);
    border-radius: var(--radius-md);
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.4);
    animation: fadeIn 0.2s ease-out;
  }

  .progress-banner.finished {
    border-color: var(--accent-green);
  }

  .banner-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 6px;
  }

  .title-group {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .title {
    font-family: var(--font-mono);
    font-weight: 700;
    font-size: 0.88rem;
    color: var(--text-main);
  }

  .header-right {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  .stats-group {
    display: flex;
    gap: 6px;
  }

  .stat-tag {
    display: flex;
    align-items: center;
    gap: 3px;
    font-family: var(--font-mono);
    font-size: 0.72rem;
    padding: 1px 6px;
    border-radius: var(--radius-sm);
  }

  .stat-tag.success {
    background: rgba(74, 222, 128, 0.15);
    color: #4ade80;
    border: 1px solid rgba(74, 222, 128, 0.3);
  }

  .stat-tag.skip {
    background: rgba(148, 163, 184, 0.15);
    color: #94a3b8;
    border: 1px solid rgba(148, 163, 184, 0.3);
  }

  .stat-tag.error {
    background: rgba(248, 113, 113, 0.15);
    color: #f87171;
    border: 1px solid rgba(248, 113, 113, 0.3);
  }

  .close-btn {
    background: none;
    border: none;
    color: var(--text-muted);
    cursor: pointer;
    padding: 2px;
    display: flex;
    align-items: center;
    border-radius: var(--radius-sm);
    transition: color 0.15s ease;
  }

  .close-btn:hover {
    color: var(--text-main);
  }

  .detail-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-family: var(--font-mono);
    font-size: 0.76rem;
    margin-bottom: 6px;
  }

  .repo-name {
    color: var(--accent-cyan);
    font-weight: 600;
  }

  .step-msg {
    color: var(--text-muted);
    flex: 1;
  }

  .percent-text {
    color: var(--text-dim);
    font-weight: 600;
  }

  .progress-bar-track {
    width: 100%;
    height: 6px;
    background: var(--bg-surface-elevated);
    border-radius: 3px;
    overflow: hidden;
    position: relative;
    border: 1px solid var(--border-color);
  }

  .progress-bar-fill {
    height: 100%;
    background: linear-gradient(90deg, var(--accent-blue), var(--accent-cyan));
    transition: width 0.3s ease;
    border-radius: 3px;
    position: relative;
  }

  .progress-bar-fill::after {
    content: '';
    position: absolute;
    top: 0; left: 0; right: 0; bottom: 0;
    background: linear-gradient(
      90deg,
      rgba(255, 255, 255, 0) 0%,
      rgba(255, 255, 255, 0.3) 50%,
      rgba(255, 255, 255, 0) 100%
    );
    animation: shimmer 1.5s infinite;
  }

  .progress-bar-fill.complete {
    background: linear-gradient(90deg, #22c55e, #4ade80);
  }

  .progress-bar-fill.complete::after {
    display: none;
  }

  :global(.text-cyan) {
    color: var(--accent-cyan);
  }

  :global(.text-success) {
    color: var(--accent-green);
  }

  @keyframes shimmer {
    0% { transform: translateX(-100%); }
    100% { transform: translateX(100%); }
  }

  @keyframes fadeIn {
    from { opacity: 0; transform: translateY(-4px); }
    to { opacity: 1; transform: translateY(0); }
  }
</style>
