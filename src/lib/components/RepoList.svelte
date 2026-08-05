<script lang="ts">
  import RepoCard from './RepoCard.svelte';
  import RepoTableRow from './RepoTableRow.svelte';
  import type { MatchedRepo } from '$lib/types';
  import { Layers, LayoutGrid, Grid, List } from 'lucide-svelte';

  export let repos: MatchedRepo[] = [];
  export let searchQuery: string = '';
  export let onBackupSingle: (repo: MatchedRepo) => void;
  export let onOpenExplorer: (path: string) => void;
  export let isBackingUp: boolean = false;
  export let isDriveConnected: boolean = true;
  export let activeRepoName: string | null = null;
  export let activeStep: string | null = null;

  let activeTab: string = 'all';
  type ViewMode = 'grid' | 'compact' | 'table';
  export let viewMode: ViewMode = 'grid';
  export let onViewModeChange: ((mode: ViewMode) => void) | undefined = undefined;

  function setViewMode(mode: ViewMode) {
    viewMode = mode;
    if (onViewModeChange) {
      onViewModeChange(mode);
    }
  }

  $: filteredRepos = repos.filter(repo => {
    // 検索フィルタ
    if (searchQuery.trim()) {
      const q = searchQuery.toLowerCase();
      const nameMatch = repo.name.toLowerCase().includes(q);
      const ownerMatch = repo.owner?.toLowerCase().includes(q);
      const pathMatch = repo.localPath?.toLowerCase().includes(q);
      if (!nameMatch && !ownerMatch && !pathMatch) return false;
    }

    // タブフィルタ
    switch (activeTab) {
      case 'needed': return repo.needsBackup;
      case 'modified': return !!(repo.localGitStatus && repo.localGitStatus !== 'Clean');
      case 'remote': return repo.source === 'GitHub';
      case 'local': return repo.source === 'Local';
      case 'uptodate': return !repo.needsBackup && repo.status !== 'Offline';
      default: return true;
    }
  });

  const tabs = [
    { id: 'all', label: 'すべて' },
    { id: 'needed', label: '要バックアップ' },
    { id: 'modified', label: '未コミット/未追跡' },
    { id: 'remote', label: 'GitHubのみ' },
    { id: 'local', label: 'ローカルのみ' },
    { id: 'uptodate', label: '同期済み' }
  ];
</script>

<div class="repo-list-container">
  <div class="tabs-bar">
    <div class="tabs-list">
      {#each tabs as tab}
        <button 
          class="tab-item" 
          class:active={activeTab === tab.id}
          on:click={() => activeTab = tab.id}
        >
          {tab.label}
        </button>
      {/each}
    </div>

    <div class="toolbar-right">
      <div class="result-count">
        <span>表示中: {filteredRepos.length} / {repos.length}件</span>
      </div>

      <div class="view-mode-toggle">
        <button 
          class="btn-icon mode-btn" 
          class:active={viewMode === 'grid'} 
          on:click={() => setViewMode('grid')}
          title="標準カード表示"
        >
          <LayoutGrid size={15} />
        </button>
        <button 
          class="btn-icon mode-btn" 
          class:active={viewMode === 'compact'} 
          on:click={() => setViewMode('compact')}
          title="コンパクトカード表示"
        >
          <Grid size={15} />
        </button>
        <button 
          class="btn-icon mode-btn" 
          class:active={viewMode === 'table'} 
          on:click={() => setViewMode('table')}
          title="テーブル表示"
        >
          <List size={15} />
        </button>
      </div>
    </div>
  </div>

  {#if filteredRepos.length === 0}
    <div class="empty-state geek-panel">
      <Layers size={32} class="empty-icon" />
      <p class="empty-title">該当するリポジトリがありません</p>
      <p class="empty-sub">検索キーワードを変更するか、上部ヘッダーから [ローカルスキャン] または [GitHub取得] を実行してください。</p>
    </div>
  {:else if viewMode === 'table'}
    <div class="repo-table-container geek-panel">
      <table class="repo-table">
        <thead>
          <tr>
            <th>同期ステータス</th>
            <th>Git状態</th>
            <th>リポジトリ</th>
            <th>ソース</th>
            <th>ローカルパス</th>
            <th>ブランチ/SHA</th>
            <th>最終バックアップ</th>
            <th style="text-align: right;">操作</th>
          </tr>
        </thead>
        <tbody>
          {#each filteredRepos as repo (repo.id)}
            <RepoTableRow 
              {repo}
              onBackup={onBackupSingle}
              onOpenExplorer={onOpenExplorer}
              {isBackingUp}
              {isDriveConnected}
              {activeRepoName}
              {activeStep}
            />
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <div class="repo-grid" class:dense={viewMode === 'compact'}>
      {#each filteredRepos as repo (repo.id)}
        <RepoCard 
          {repo} 
          onBackup={onBackupSingle} 
          onOpenExplorer={onOpenExplorer}
          {isBackingUp}
          {isDriveConnected}
          {activeRepoName}
          {activeStep}
          compact={viewMode === 'compact'}
        />
      {/each}
    </div>
  {/if}
</div>

<style>
  .repo-list-container {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .tabs-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    border-bottom: 1px solid var(--border-color);
    padding-bottom: 6px;
    gap: 10px;
    flex-wrap: wrap;
  }

  .tabs-list {
    display: flex;
    gap: 3px;
    overflow-x: auto;
  }

  .tab-item {
    background: transparent;
    border: 1px solid transparent;
    color: var(--text-dim);
    padding: 3px 8px;
    border-radius: var(--radius-sm);
    font-size: 0.76rem;
    font-family: var(--font-mono);
    cursor: pointer;
    transition: all 0.12s ease;
    white-space: nowrap;
  }

  .tab-item:hover {
    color: var(--text-main);
    background: var(--bg-surface-elevated);
    border-color: var(--border-color);
  }

  .tab-item.active {
    color: #ffffff;
    background: #1e293b;
    border-color: #3b82f6;
    font-weight: 600;
  }

  .toolbar-right {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .result-count {
    font-family: var(--font-mono);
    font-size: 0.74rem;
    color: var(--text-dim);
  }

  .view-mode-toggle {
    display: flex;
    align-items: center;
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    border-radius: var(--radius-sm);
    padding: 1px;
    gap: 1px;
  }

  .mode-btn {
    padding: 3px 6px;
    border-radius: 2px;
    color: var(--text-dim);
  }

  .mode-btn:hover {
    color: var(--text-main);
  }

  .mode-btn.active {
    background: #2563eb;
    color: #ffffff;
  }

  .repo-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(310px, 1fr));
    gap: 10px;
  }

  .repo-grid.dense {
    grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
    gap: 8px;
  }

  .empty-state {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding: 40px 20px;
    text-align: center;
    background: var(--bg-surface);
  }

  :global(.empty-icon) {
    color: var(--text-dim);
    margin-bottom: 8px;
  }

  .empty-title {
    font-family: var(--font-mono);
    font-weight: 600;
    font-size: 0.9rem;
    color: var(--text-main);
    margin-bottom: 4px;
  }

  .empty-sub {
    font-size: 0.78rem;
    color: var(--text-muted);
  }
</style>

