<script lang="ts">
  import RepoCard from './RepoCard.svelte';
  import RepoTableRow from './RepoTableRow.svelte';
  import type { MatchedRepo, SortOption } from '$lib/types';
  import { 
    Layers, 
    LayoutGrid, 
    Grid, 
    List, 
    Play, 
    X, 
    ArrowUpDown, 
    CheckCircle2 
  } from 'lucide-svelte';

  export let repos: MatchedRepo[] = [];
  export let searchQuery: string = '';
  export let onBackupSingle: (repo: MatchedRepo) => void;
  export let onOpenExplorer: (path: string) => void;
  export let onOpenBackupExplorer: ((path: string) => void) | undefined = undefined;
  export let onBackupSelected: ((repos: MatchedRepo[]) => void) | undefined = undefined;
  export let isBackingUp: boolean = false;
  export let isDriveConnected: boolean = true;
  export let activeRepoName: string | null = null;
  export let activeStep: string | null = null;

  let activeTab: string = 'all';
  type ViewMode = 'grid' | 'compact' | 'table';
  export let viewMode: ViewMode = 'grid';
  export let onViewModeChange: ((mode: ViewMode) => void) | undefined = undefined;

  let sortBy: SortOption = 'name-asc';
  let selectedIds: Set<string> = new Set();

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

  $: sortedRepos = [...filteredRepos].sort((a, b) => {
    switch (sortBy) {
      case 'name-asc':
        return a.name.localeCompare(b.name);
      case 'name-desc':
        return b.name.localeCompare(a.name);
      case 'needs-backup':
        if (a.needsBackup !== b.needsBackup) {
          return a.needsBackup ? -1 : 1;
        }
        return a.name.localeCompare(b.name);
      case 'modified': {
        const aMod = !!(a.localGitStatus && a.localGitStatus !== 'Clean');
        const bMod = !!(b.localGitStatus && b.localGitStatus !== 'Clean');
        if (aMod !== bMod) return aMod ? -1 : 1;
        return a.name.localeCompare(b.name);
      }
      case 'backup-desc':
        if (!a.lastBackup && !b.lastBackup) return a.name.localeCompare(b.name);
        if (!a.lastBackup) return 1;
        if (!b.lastBackup) return -1;
        return new Date(b.lastBackup).getTime() - new Date(a.lastBackup).getTime();
      case 'backup-asc':
        if (!a.lastBackup && !b.lastBackup) return a.name.localeCompare(b.name);
        if (!a.lastBackup) return -1;
        if (!b.lastBackup) return 1;
        return new Date(a.lastBackup).getTime() - new Date(b.lastBackup).getTime();
      default:
        return 0;
    }
  });

  $: allFilteredSelected = sortedRepos.length > 0 && sortedRepos.every(r => selectedIds.has(r.id));

  function toggleSelect(repo: MatchedRepo) {
    if (selectedIds.has(repo.id)) {
      selectedIds.delete(repo.id);
    } else {
      selectedIds.add(repo.id);
    }
    selectedIds = new Set(selectedIds);
  }

  function toggleSelectAllFiltered() {
    if (allFilteredSelected) {
      for (const r of sortedRepos) {
        selectedIds.delete(r.id);
      }
    } else {
      for (const r of sortedRepos) {
        selectedIds.add(r.id);
      }
    }
    selectedIds = new Set(selectedIds);
  }

  function selectNeedsBackupOnly() {
    selectedIds.clear();
    for (const r of sortedRepos) {
      if (r.needsBackup) {
        selectedIds.add(r.id);
      }
    }
    selectedIds = new Set(selectedIds);
  }

  function clearSelection() {
    selectedIds.clear();
    selectedIds = new Set();
  }

  function handleBackupSelectedRepos() {
    if (!onBackupSelected) return;
    const targets = repos.filter(r => selectedIds.has(r.id));
    if (targets.length > 0) {
      onBackupSelected(targets);
    }
  }

  function toggleSort(target: SortOption) {
    if (sortBy === target) {
      if (target === 'name-asc') sortBy = 'name-desc';
      else if (target === 'name-desc') sortBy = 'name-asc';
      else if (target === 'backup-desc') sortBy = 'backup-asc';
      else if (target === 'backup-asc') sortBy = 'backup-desc';
    } else {
      sortBy = target;
    }
  }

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
      <div class="sort-box">
        <ArrowUpDown size={12} class="sort-icon" />
        <select bind:value={sortBy} class="sort-select" title="並び替え">
          <option value="name-asc">名前 (昇順 A-Z)</option>
          <option value="name-desc">名前 (降順 Z-A)</option>
          <option value="needs-backup">要バックアップ優先</option>
          <option value="modified">未コミット変更優先</option>
          <option value="backup-desc">最終バックアップ (新しい順)</option>
          <option value="backup-asc">最終バックアップ (古い順)</option>
        </select>
      </div>

      <div class="result-count">
        <span>表示: {sortedRepos.length} / {repos.length}件</span>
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

  <!-- 複数選択時の一括アクションバー -->
  {#if selectedIds.size > 0}
    <div class="selection-bar geek-panel">
      <div class="selection-info">
        <CheckCircle2 size={15} class="selection-icon" />
        <span class="selection-count"><strong>{selectedIds.size}</strong> 件選択中</span>
      </div>

      <div class="selection-actions">
        <button 
          class="btn btn-primary btn-sm" 
          on:click={handleBackupSelectedRepos}
          disabled={isBackingUp || !isDriveConnected}
          title={!isDriveConnected ? "保存先ドライブが未接続です" : "選択したリポジトリを一括バックアップ"}
        >
          <Play size={12} />
          <span>選択分をバックアップ ({selectedIds.size})</span>
        </button>

        <button class="btn btn-secondary btn-sm" on:click={selectNeedsBackupOnly}>
          <span>要バックアップのみ選択</span>
        </button>

        <button class="btn btn-secondary btn-sm" on:click={toggleSelectAllFiltered}>
          <span>{allFilteredSelected ? '表示中の全選択解除' : '表示中の全選択'}</span>
        </button>

        <button class="btn-icon" on:click={clearSelection} title="選択解除">
          <X size={14} />
        </button>
      </div>
    </div>
  {/if}

  {#if sortedRepos.length === 0}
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
            <th style="width: 32px; text-align: center;">
              <input 
                type="checkbox" 
                checked={allFilteredSelected}
                class="header-checkbox"
                on:change={toggleSelectAllFiltered}
                title="表示中の全選択 / 解除"
              />
            </th>
            <th class="clickable-header" on:click={() => toggleSort('needs-backup')}>
              <span>同期ステータス</span>
              {#if sortBy === 'needs-backup'}<span class="sort-arrow">▼</span>{/if}
            </th>
            <th class="clickable-header" on:click={() => toggleSort('modified')}>
              <span>Git状態</span>
              {#if sortBy === 'modified'}<span class="sort-arrow">▼</span>{/if}
            </th>
            <th class="clickable-header" on:click={() => toggleSort('name-asc')}>
              <span>リポジトリ</span>
              {#if sortBy === 'name-asc'}<span class="sort-arrow">▲</span>{:else if sortBy === 'name-desc'}<span class="sort-arrow">▼</span>{/if}
            </th>
            <th>ソース</th>
            <th>ローカルパス</th>
            <th>ブランチ/SHA</th>
            <th class="clickable-header" on:click={() => toggleSort('backup-desc')}>
              <span>最終バックアップ</span>
              {#if sortBy === 'backup-desc'}<span class="sort-arrow">▼</span>{:else if sortBy === 'backup-asc'}<span class="sort-arrow">▲</span>{/if}
            </th>
            <th style="text-align: right;">操作</th>
          </tr>
        </thead>
        <tbody>
          {#each sortedRepos as repo (repo.id)}
            <RepoTableRow 
              {repo}
              selected={selectedIds.has(repo.id)}
              onToggleSelect={toggleSelect}
              onBackup={onBackupSingle}
              onOpenExplorer={onOpenExplorer}
              {onOpenBackupExplorer}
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
      {#each sortedRepos as repo (repo.id)}
        <RepoCard 
          {repo}
          selected={selectedIds.has(repo.id)}
          onToggleSelect={toggleSelect}
          onBackup={onBackupSingle} 
          onOpenExplorer={onOpenExplorer}
          {onOpenBackupExplorer}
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
    gap: 10px;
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
    gap: 10px;
    flex-wrap: wrap;
  }

  .sort-box {
    display: flex;
    align-items: center;
    gap: 4px;
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    border-radius: var(--radius-sm);
    padding: 2px 6px;
  }

  :global(.sort-icon) {
    color: var(--text-dim);
  }

  .sort-select {
    background: transparent;
    border: none;
    color: var(--text-main);
    font-family: var(--font-mono);
    font-size: 0.73rem;
    outline: none;
    cursor: pointer;
  }

  .sort-select option {
    background: var(--bg-surface);
    color: var(--text-main);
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

  /* 複数選択アクションバー */
  .selection-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 12px;
    background: rgba(30, 41, 59, 0.95);
    border: 1px solid #3b82f6;
    border-radius: var(--radius-sm);
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.3);
    animation: fadeIn 0.15s ease-out;
    gap: 10px;
    flex-wrap: wrap;
  }

  .selection-info {
    display: flex;
    align-items: center;
    gap: 6px;
    font-family: var(--font-mono);
    font-size: 0.8rem;
    color: var(--text-main);
  }

  :global(.selection-icon) {
    color: #38bdf8;
  }

  .selection-count strong {
    color: #38bdf8;
  }

  .selection-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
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

  .clickable-header {
    cursor: pointer;
    user-select: none;
    transition: color 0.12s ease;
  }

  .clickable-header:hover {
    color: var(--text-main);
  }

  .sort-arrow {
    font-size: 0.65rem;
    margin-left: 3px;
    color: #38bdf8;
  }

  .header-checkbox {
    cursor: pointer;
    accent-color: #2563eb;
  }

  @keyframes fadeIn {
    from { opacity: 0; transform: translateY(-4px); }
    to { opacity: 1; transform: translateY(0); }
  }
</style>

