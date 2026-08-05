<script lang="ts">
  import { X, RefreshCw, Terminal } from 'lucide-svelte';

  export let logs: string[] = [];
  export let isOpen: boolean = false;
  export let onClose: () => void;
  export let onRefresh: () => void;
</script>

{#if isOpen}
  <div class="modal-overlay" role="dialog" aria-modal="true" tabindex="-1" on:click|self={onClose} on:keydown={(e) => e.key === 'Escape' && onClose()}>
    <div class="modal-card geek-panel">
      <div class="modal-header">
        <div class="header-title">
          <Terminal size={16} class="accent-icon" />
          <h2>~$ repo-harbor --ログ</h2>
        </div>
        
        <div class="header-actions">
          <button class="btn-icon" on:click={onRefresh} title="ログ更新">
            <RefreshCw size={15} />
          </button>
          <button class="btn-icon" on:click={onClose} title="閉じる">
            <X size={16} />
          </button>
        </div>
      </div>

      <div class="modal-body">
        {#if logs.length === 0}
          <div class="empty-log">
            <p>[ログ記録がありません]</p>
            <span>バックアップ処理が実行されると、詳細な実行ログがリアルタイムに表示されます。</span>
          </div>
        {:else}
          <div class="log-console">
            {#each logs as line, i}
              <div class="log-line" class:success={line.includes('SUCCESS')} class:failed={line.includes('FAILED')}>
                <span class="line-num">{(i + 1).toString().padStart(3, '0')}</span>
                <span class="line-content">{line}</span>
              </div>
            {/each}
          </div>
        {/if}
      </div>

      <div class="modal-footer">
        <button class="btn btn-secondary" on:click={onClose}>閉じる</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .modal-card {
    width: 100%;
    max-width: 740px;
    max-height: 80vh;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }

  .modal-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 10px 14px;
    border-bottom: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
  }

  .header-title {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .header-title h2 {
    font-family: var(--font-mono);
    font-size: 0.9rem;
    font-weight: 600;
    color: var(--text-main);
  }

  :global(.accent-icon) {
    color: var(--accent-cyan);
  }

  .header-actions {
    display: flex;
    gap: 4px;
  }

  .modal-body {
    padding: 10px;
    overflow-y: auto;
    flex: 1;
    background: #07090d;
  }

  .empty-log {
    padding: 40px 20px;
    text-align: center;
    font-family: var(--font-mono);
    color: var(--text-dim);
    font-size: 0.8rem;
  }

  .empty-log p {
    color: var(--text-muted);
    font-weight: 600;
    margin-bottom: 6px;
  }

  .log-console {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-family: var(--font-mono);
    font-size: 0.76rem;
  }

  .log-line {
    display: flex;
    gap: 8px;
    padding: 2px 5px;
    border-radius: 2px;
    white-space: pre-wrap;
    word-break: break-all;
    color: #94a3b8;
  }

  .line-num {
    color: #475569;
    user-select: none;
    min-width: 24px;
  }

  .line-content {
    flex: 1;
  }

  .log-line.success {
    color: #4ade80;
    background: rgba(34, 197, 94, 0.06);
  }

  .log-line.failed {
    color: #f87171;
    background: rgba(239, 68, 68, 0.08);
  }

  .modal-footer {
    display: flex;
    justify-content: flex-end;
    padding: 8px 14px;
    border-top: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
  }
</style>

