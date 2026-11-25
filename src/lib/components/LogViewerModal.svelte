<script lang="ts">
  import { modalFocus } from '#lib/modalFocus.ts';
  import { X, RefreshCw, Terminal, Copy, Check, Filter } from '@lucide/svelte';

  export let logs: string[] = [];
  export let isOpen: boolean = false;
  export let onClose: () => void;
  export let onRefresh: () => void;

  let filterType: 'all' | 'success' | 'failed' | 'skipped' = 'all';
  let searchQuery: string = '';
  let copied: boolean = false;

  $: filteredLogs = logs.filter(line => {
    if (filterType === 'success' && !line.includes('SUCCESS')) return false;
    if (filterType === 'failed' && !line.includes('FAILED')) return false;
    if (filterType === 'skipped' && !line.includes('SKIPPED')) return false;

    if (searchQuery.trim()) {
      return line.toLowerCase().includes(searchQuery.toLowerCase());
    }
    return true;
  });

  async function copyLogs() {
    try {
      await navigator.clipboard.writeText(filteredLogs.join('\n'));
      copied = true;
      setTimeout(() => {
        copied = false;
      }, 2000);
    } catch (e) {
      console.error('クリップボードコピー失敗:', e);
    }
  }
</script>

{#if isOpen}
  <div class="modal-overlay" use:modalFocus aria-label="実行ログ" role="dialog" aria-modal="true" tabindex="-1" on:click|self={onClose} on:keydown={(e) => e.key === 'Escape' && onClose()}>
    <div class="modal-card geek-panel">
      <div class="modal-header">
        <div class="header-title">
          <Terminal size={16} class="accent-icon" />
          <h2>実行ログ</h2>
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

      <!-- フィルター・検索バー -->
      <div class="log-toolbar">
        <div class="filter-tabs">
          <button 
            class="filter-tab" 
            class:active={filterType === 'all'} 
            on:click={() => filterType = 'all'}
          >
            すべて ({logs.length})
          </button>
          <button 
            class="filter-tab success" 
            class:active={filterType === 'success'} 
            on:click={() => filterType = 'success'}
          >
            成功
          </button>
          <button 
            class="filter-tab skipped" 
            class:active={filterType === 'skipped'} 
            on:click={() => filterType = 'skipped'}
          >
            スキップ
          </button>
          <button 
            class="filter-tab failed" 
            class:active={filterType === 'failed'} 
            on:click={() => filterType = 'failed'}
          >
            エラー
          </button>
        </div>

        <div class="log-search-group">
          <input 
            type="text" 
            placeholder="ログ内を検索..." 
            bind:value={searchQuery}
            class="log-search-input"
          />
          <button class="btn btn-secondary btn-sm" on:click={copyLogs} disabled={filteredLogs.length === 0} title="表示中のログをコピー">
            {#if copied}
              <Check size={12} class="text-success" />
              <span>コピー完了</span>
            {:else}
              <Copy size={12} />
              <span>コピー</span>
            {/if}
          </button>
        </div>
      </div>

      <div class="modal-body">
        {#if filteredLogs.length === 0}
          <div class="empty-log">
            <p>表示するログがありません</p>
            <span>フィルター条件を変更するか、バックアップを実行してください。</span>
          </div>
        {:else}
          <div class="log-console">
            {#each filteredLogs as line, i}
              <div class="log-line" class:success={line.includes('SUCCESS')} class:failed={line.includes('FAILED')} class:skipped={line.includes('SKIPPED')}>
                <span class="line-num">{(i + 1).toString().padStart(3, '0')}</span>
                <span class="line-content">{line}</span>
              </div>
            {/each}
          </div>
        {/if}
      </div>

      <div class="modal-footer">
        <span class="log-stats">表示中: {filteredLogs.length} / {logs.length} 行</span>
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
    padding: 16px 20px;
    border-bottom: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
  }

  .header-title {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .header-title h2 {
    font-family: var(--font-sans);
    font-size: 1.1rem;
    font-weight: 650;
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
    background: var(--bg-input);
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

  .log-line.skipped {
    color: #94a3b8;
    background: rgba(148, 163, 184, 0.04);
  }

  .log-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 12px;
    background: var(--bg-surface);
    border-bottom: 1px solid var(--border-color);
    gap: 8px;
    flex-wrap: wrap;
  }

  .filter-tabs {
    display: flex;
    gap: 3px;
  }

  .filter-tab {
    background: transparent;
    border: 1px solid transparent;
    color: var(--text-dim);
    padding: 2px 7px;
    border-radius: var(--radius-sm);
    font-size: 0.72rem;
    font-family: var(--font-mono);
    cursor: pointer;
    transition: all 0.12s ease;
  }

  .filter-tab:hover {
    color: var(--text-main);
    background: var(--bg-surface-elevated);
    border-color: var(--border-color);
  }

  .filter-tab.active {
    color: #ffffff;
    background: #1e293b;
    border-color: #3b82f6;
    font-weight: 600;
  }

  .filter-tab.success.active {
    border-color: rgba(34, 197, 94, 0.5);
    color: #4ade80;
  }

  .filter-tab.skipped.active {
    border-color: rgba(148, 163, 184, 0.5);
    color: #cbd5e1;
  }

  .filter-tab.failed.active {
    border-color: rgba(239, 68, 68, 0.5);
    color: #f87171;
  }

  .log-search-group {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .log-search-input {
    width: 140px;
    padding: 3px 6px;
    font-size: 0.72rem;
  }

  .log-stats {
    font-family: var(--font-mono);
    font-size: 0.72rem;
    color: var(--text-dim);
  }

  .modal-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 8px 14px;
    border-top: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
  }

  .btn-sm {
    padding: 3px 6px;
    font-size: 0.72rem;
  }

  :global(.text-success) {
    color: var(--accent-green);
  }
</style>

