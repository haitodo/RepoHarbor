<script lang="ts">
  import RepoCard from './RepoCard.svelte';
  import RepoTableRow from './RepoTableRow.svelte';
  import CustomTargetCard from './CustomTargetCard.svelte';
  import CustomTargetTableRow from './CustomTargetTableRow.svelte';
  import type { MatchedRepo, CustomBackupTarget, SortOption } from '#lib/types.ts';
  import { 
    Layers, 
    LayoutGrid, 
    Grid, 
    List, 
    Play, 
    X, 
    ArrowUpDown, 
    CheckCircle2,
    FolderPlus,
    FilePlus,
    FolderSearch,
    Tag
  } from '@lucide/svelte';

  export let repos: MatchedRepo[] = [];
  export let customTargets: CustomBackupTarget[] = [];
  export let userCategories: string[] = [];
  export let searchQuery: string = '';
  export let onBackupSingle: (repo: MatchedRepo) => void;
  export let onOpenExplorer: (path: string) => void;
  export let onOpenBackupExplorer: ((path: string) => void) | undefined = undefined;
  export let onBackupSelected: ((repos: MatchedRepo[]) => void) | undefined = undefined;
  export let onBackupCustomTarget: ((target: CustomBackupTarget) => void) | undefined = undefined;
  export let onEditCustomTarget: ((target: CustomBackupTarget) => void) | undefined = undefined;
  export let onDeleteCustomTarget: ((target: CustomBackupTarget) => void) | undefined = undefined;
  export let onBackupSelectedUnified: ((selectedRepos: MatchedRepo[], selectedTargets: CustomBackupTarget[]) => void) | undefined = undefined;
  export let onAddFolder: (() => void) | undefined = undefined;
  export let onAddFile: (() => void) | undefined = undefined;
  export let onScanLocal: (() => void) | undefined = undefined;
  export let isBackingUp: boolean = false;
  export let isDriveConnected: boolean = true;
  export let activeRepoName: string | null = null;
  export let activeStep: string | null = null;

  type ViewMode = 'grid' | 'compact' | 'table';
  export let viewMode: ViewMode = 'grid';
  export let onViewModeChange: ((mode: ViewMode) => void) | undefined = undefined;

  let activeTab: string = 'all';
  let activeCategory: string = 'all';
  let sortBy: SortOption = 'needs-backup';

  let selectedRepoIds: Set<string> = new Set();
  let selectedTargetIds: Set<string> = new Set();

  function setViewMode(mode: ViewMode) {
    viewMode = mode;
    if (onViewModeChange) {
      onViewModeChange(mode);
    }
  }

  // カテゴリ一覧の動的抽出
  $: allCategories = Array.from(
    new Set([
      'all',
      'Git',
      ...(userCategories && userCategories.length > 0 ? userCategories : ['Documents', 'Configs', 'Projects', 'Media', 'Other']),
      ...customTargets.map(t => t.category).filter(Boolean)
    ])
  );

  function getCategoryLabel(cat: string): string {
    switch (cat) {
      case 'all': return '全カテゴリ';
      case 'Git': return 'Gitリポジトリ';
      case 'Documents': return 'ドキュメント';
      case 'Configs': return '設定・環境';
      case 'Projects': return 'プロジェクト';
      case 'Media': return 'メディア';
      case 'Other': return 'その他';
      default: return cat;
    }
  }

  // フィルタリング: Git リポジトリ
  $: filteredRepos = repos.filter(repo => {
    // タブによる大分類フィルタ
    if (activeTab === 'custom') return false;
    if (activeTab === 'needed' && !repo.needsBackup) return false;

    // カテゴリフィルタ
    if (activeCategory !== 'all' && activeCategory !== 'Git') return false;

    // 検索クエリ
    if (searchQuery.trim()) {
      const q = searchQuery.toLowerCase();
      const nameMatch = repo.name.toLowerCase().includes(q);
      const ownerMatch = repo.owner?.toLowerCase().includes(q);
      const pathMatch = repo.localPath?.toLowerCase().includes(q);
      if (!nameMatch && !ownerMatch && !pathMatch) return false;
    }

    return true;
  });

  // フィルタリング: ファイル・フォルダ (Custom Targets)
  $: filteredTargets = customTargets.filter(target => {
    // タブによる大分類フィルタ
    if (activeTab === 'git') return false;
    if (activeTab === 'needed' && (!target.enabled || !target.needsBackup)) return false;

    // カテゴリフィルタ
    if (activeCategory !== 'all') {
      if (activeCategory === 'Git') return false;
      if (getCategoryLabel(target.category) !== getCategoryLabel(activeCategory)) return false;
    }

    // 検索クエリ
    if (searchQuery.trim()) {
      const q = searchQuery.toLowerCase();
      const nameMatch = target.name.toLowerCase().includes(q);
      const pathMatch = target.path.toLowerCase().includes(q);
      const catMatch = target.category.toLowerCase().includes(q);
      const descMatch = target.description?.toLowerCase().includes(q);
      if (!nameMatch && !pathMatch && !catMatch && !descMatch) return false;
    }

    return true;
  });

  function getTimestamp(dateStr: string | null | undefined): number {
    if (!dateStr) return 0;
    const time = Date.parse(dateStr);
    return Number.isNaN(time) ? 0 : time;
  }

  // ソート処理
  $: sortedRepos = [...filteredRepos].sort((a, b) => {
    switch (sortBy) {
      case 'name-asc': return a.name.localeCompare(b.name);
      case 'name-desc': return b.name.localeCompare(a.name);
      case 'needs-backup':
        if (a.needsBackup !== b.needsBackup) return a.needsBackup ? -1 : 1;
        return a.name.localeCompare(b.name);
      case 'backup-desc': {
        const timeA = a.lastBackup ? getTimestamp(a.lastBackup) : 0;
        const timeB = b.lastBackup ? getTimestamp(b.lastBackup) : 0;
        if (timeA === 0 && timeB === 0) return a.name.localeCompare(b.name);
        if (timeA === 0) return 1;
        if (timeB === 0) return -1;
        return timeB - timeA;
      }
      case 'backup-asc': {
        const timeA = a.lastBackup ? getTimestamp(a.lastBackup) : 0;
        const timeB = b.lastBackup ? getTimestamp(b.lastBackup) : 0;
        if (timeA === 0 && timeB === 0) return a.name.localeCompare(b.name);
        if (timeA === 0) return -1;
        if (timeB === 0) return 1;
        return timeA - timeB;
      }
      default: return 0;
    }
  });

  $: sortedTargets = [...filteredTargets].sort((a, b) => {
    switch (sortBy) {
      case 'name-asc': return a.name.localeCompare(b.name);
      case 'name-desc': return b.name.localeCompare(a.name);
      case 'needs-backup':
        if (a.needsBackup !== b.needsBackup) return a.needsBackup ? -1 : 1;
        return a.name.localeCompare(b.name);
      case 'backup-desc': {
        const timeA = a.lastBackup ? getTimestamp(a.lastBackup) : 0;
        const timeB = b.lastBackup ? getTimestamp(b.lastBackup) : 0;
        if (timeA === 0 && timeB === 0) return a.name.localeCompare(b.name);
        if (timeA === 0) return 1;
        if (timeB === 0) return -1;
        return timeB - timeA;
      }
      case 'backup-asc': {
        const timeA = a.lastBackup ? getTimestamp(a.lastBackup) : 0;
        const timeB = b.lastBackup ? getTimestamp(b.lastBackup) : 0;
        if (timeA === 0 && timeB === 0) return a.name.localeCompare(b.name);
        if (timeA === 0) return -1;
        if (timeB === 0) return 1;
        return timeA - timeB;
      }
      default: return 0;
    }
  });

  $: totalFilteredCount = sortedRepos.length + sortedTargets.length;
  $: totalSelectedCount = selectedRepoIds.size + selectedTargetIds.size;
  $: allFilteredSelected = totalFilteredCount > 0 && 
    sortedRepos.every(r => selectedRepoIds.has(r.id)) && 
    sortedTargets.every(t => selectedTargetIds.has(t.id));

  function toggleSelectRepo(repo: MatchedRepo) {
    if (selectedRepoIds.has(repo.id)) {
      selectedRepoIds.delete(repo.id);
    } else {
      selectedRepoIds.add(repo.id);
    }
    selectedRepoIds = new Set(selectedRepoIds);
  }

  function toggleSelectTarget(target: CustomBackupTarget) {
    if (selectedTargetIds.has(target.id)) {
      selectedTargetIds.delete(target.id);
    } else {
      selectedTargetIds.add(target.id);
    }
    selectedTargetIds = new Set(selectedTargetIds);
  }

  function toggleSelectAllFiltered() {
    if (allFilteredSelected) {
      for (const r of sortedRepos) selectedRepoIds.delete(r.id);
      for (const t of sortedTargets) selectedTargetIds.delete(t.id);
    } else {
      for (const r of sortedRepos) selectedRepoIds.add(r.id);
      for (const t of sortedTargets) selectedTargetIds.add(t.id);
    }
    selectedRepoIds = new Set(selectedRepoIds);
    selectedTargetIds = new Set(selectedTargetIds);
  }

  function selectNeedsBackupOnly() {
    selectedRepoIds.clear();
    selectedTargetIds.clear();
    for (const r of sortedRepos) {
      if (r.needsBackup) selectedRepoIds.add(r.id);
    }
    for (const t of sortedTargets) {
      if (t.enabled && t.needsBackup) selectedTargetIds.add(t.id);
    }
    selectedRepoIds = new Set(selectedRepoIds);
    selectedTargetIds = new Set(selectedTargetIds);
  }

  function clearSelection() {
    selectedRepoIds.clear();
    selectedTargetIds.clear();
    selectedRepoIds = new Set();
    selectedTargetIds = new Set();
  }

  function handleBackupSelectedUnified() {
    const targetRepos = repos.filter(r => selectedRepoIds.has(r.id));
    const targetCustoms = customTargets.filter(t => selectedTargetIds.has(t.id));

    if (onBackupSelectedUnified) {
      onBackupSelectedUnified(targetRepos, targetCustoms);
    } else if (onBackupSelected && targetRepos.length > 0) {
      onBackupSelected(targetRepos);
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

  $: totalGitNeeds = repos.filter(r => r.needsBackup).length;
  $: totalTargetNeeds = customTargets.filter(t => t.enabled && t.needsBackup).length;
  $: totalAllNeeds = totalGitNeeds + totalTargetNeeds;
</script>

<div class="repo-list-container">
  <!-- 大分類タブバー -->
  <div class="tabs-bar">
    <div class="tabs-list">
      <button 
        class="tab-item" 
        class:active={activeTab === 'all'}
        on:click={() => activeTab = 'all'}
      >
        すべて ({repos.length + customTargets.length})
      </button>

      <button 
        class="tab-item" 
        class:active={activeTab === 'git'}
        on:click={() => activeTab = 'git'}
      >
        Gitリポジトリ ({repos.length})
      </button>

      <button 
        class="tab-item" 
        class:active={activeTab === 'custom'}
        on:click={() => activeTab = 'custom'}
      >
        ファイル・フォルダ ({customTargets.length})
      </button>

      <button 
        class="tab-item needed-tab" 
        class:active={activeTab === 'needed'}
        on:click={() => activeTab = 'needed'}
      >
        要差分保存 ({totalAllNeeds})
      </button>
    </div>

    <div class="toolbar-right">
      <div class="sort-box">
        <ArrowUpDown size={12} class="sort-icon" />
        <select bind:value={sortBy} class="sort-select" title="並び替え">
          <option value="needs-backup">要保存優先</option>
          <option value="name-asc">名前 (昇順 A-Z)</option>
          <option value="name-desc">名前 (降順 Z-A)</option>
          <option value="backup-desc">最終バックアップ (新しい順)</option>
          <option value="backup-asc">最終バックアップ (古い順)</option>
        </select>
      </div>

      <div class="result-count">
        <span>表示: {totalFilteredCount}件</span>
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

  <!-- カテゴリ絞り込みチップバー -->
  <div class="categories-filter-bar">
    <div class="filter-label">
      <Tag size={12} />
      <span>カテゴリ:</span>
    </div>
    <div class="filter-chips">
      {#each allCategories as cat}
        <button 
          class="cat-chip" 
          class:active={activeCategory === cat}
          on:click={() => activeCategory = cat}
        >
          {getCategoryLabel(cat)}
        </button>
      {/each}
    </div>
  </div>

  <!-- 複数選択時の一括アクションバー -->
  {#if totalSelectedCount > 0}
    <div class="selection-bar geek-panel">
      <div class="selection-info">
        <CheckCircle2 size={15} class="selection-icon" />
        <span class="selection-count">
          <strong>{totalSelectedCount}</strong> 件選択中 
          <span class="selection-detail">
            (Git: {selectedRepoIds.size}件, Files: {selectedTargetIds.size}件)
          </span>
        </span>
      </div>

      <div class="selection-actions">
        <button 
          class="btn btn-primary btn-sm" 
          on:click={handleBackupSelectedUnified}
          disabled={isBackingUp || !isDriveConnected}
          title={!isDriveConnected ? "保存先ドライブが未接続です" : "選択した全対象を一括差分バックアップ"}
        >
          <Play size={12} />
          <span>選択分を一括差分保存 ({totalSelectedCount})</span>
        </button>

        <button class="btn btn-secondary btn-sm" on:click={selectNeedsBackupOnly}>
          <span>要保存のみ選択</span>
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

  <!-- アイテム一覧表示 -->
  {#if totalFilteredCount === 0}
    <div class="empty-state geek-panel">
      {#if activeTab === 'needed'}
        <CheckCircle2 size={34} class="empty-icon" style="color: var(--accent-green);" />
        <p class="empty-title">全アイテムが最新状態（同期済み）です！</p>
        <p class="empty-sub">現在差分保存が必要な対象はありません。同期が完了したアイテムは「すべて」や「ファイル・フォルダ」タブから確認・管理できます。</p>
        <div class="empty-actions">
          <button class="btn btn-primary" on:click={() => activeTab = 'all'}>
            <span>「すべて」一覧を表示</span>
          </button>
          <button class="btn btn-secondary" on:click={() => activeTab = 'custom'}>
            <span>ファイル・フォルダ一覧を表示</span>
          </button>
        </div>
      {:else}
        <Layers size={34} class="empty-icon" />
        <p class="empty-title">表示対象がありません</p>
        <p class="empty-sub">検索クエリやカテゴリフィルタを変更するか、新しいファイル・フォルダを追加してください。</p>
        
        <div class="empty-actions">
          {#if onAddFolder}
            <button class="btn btn-secondary" on:click={onAddFolder}>
              <FolderPlus size={13} />
              <span>+ フォルダを追加</span>
            </button>
          {/if}
          {#if onAddFile}
            <button class="btn btn-secondary" on:click={onAddFile}>
              <FilePlus size={13} />
              <span>+ ファイルを追加</span>
            </button>
          {/if}
          {#if onScanLocal}
            <button class="btn btn-secondary" on:click={onScanLocal}>
              <FolderSearch size={13} />
              <span>Gitローカルスキャン</span>
            </button>
          {/if}
        </div>
      {/if}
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
            <th>種別</th>
            <th class="clickable-header" on:click={() => toggleSort('name-asc')}>
              <span>対象名</span>
              {#if sortBy === 'name-asc'}<span class="sort-arrow">▲</span>{:else if sortBy === 'name-desc'}<span class="sort-arrow">▼</span>{/if}
            </th>
            <th>カテゴリ / ソース</th>
            <th>パス</th>
            <th>詳細 / SHA</th>
            <th class="clickable-header" on:click={() => toggleSort('backup-desc')}>
              <span>最終バックアップ</span>
              {#if sortBy === 'backup-desc'}<span class="sort-arrow">▼</span>{:else if sortBy === 'backup-asc'}<span class="sort-arrow">▲</span>{/if}
            </th>
            <th style="text-align: right;">操作</th>
          </tr>
        </thead>
        <tbody>
          <!-- Git リポジトリ行 -->
          {#each sortedRepos as repo (repo.id)}
            <RepoTableRow 
              {repo}
              selected={selectedRepoIds.has(repo.id)}
              onToggleSelect={toggleSelectRepo}
              onBackup={onBackupSingle}
              onOpenExplorer={onOpenExplorer}
              {onOpenBackupExplorer}
              {isBackingUp}
              {isDriveConnected}
              {activeRepoName}
              {activeStep}
            />
          {/each}

          <!-- ファイル・フォルダ行 -->
          {#each sortedTargets as target (target.id)}
            <CustomTargetTableRow 
              {target}
              selected={selectedTargetIds.has(target.id)}
              onToggleSelect={toggleSelectTarget}
              onBackup={(t) => onBackupCustomTarget && onBackupCustomTarget(t)}
              onOpenExplorer={onOpenExplorer}
              {onOpenBackupExplorer}
              onEdit={(t) => onEditCustomTarget && onEditCustomTarget(t)}
              onDelete={(t) => onDeleteCustomTarget && onDeleteCustomTarget(t)}
              {isBackingUp}
              {isDriveConnected}
              activeTargetName={activeRepoName}
              {activeStep}
            />
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <div class="repo-grid" class:dense={viewMode === 'compact'}>
      <!-- Git リポジトリカード -->
      {#each sortedRepos as repo (repo.id)}
        <RepoCard 
          {repo}
          selected={selectedRepoIds.has(repo.id)}
          onToggleSelect={toggleSelectRepo}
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

      <!-- ファイル・フォルダカード -->
      {#each sortedTargets as target (target.id)}
        <CustomTargetCard 
          {target}
          selected={selectedTargetIds.has(target.id)}
          onToggleSelect={toggleSelectTarget}
          onBackup={(t) => onBackupCustomTarget && onBackupCustomTarget(t)}
          onOpenExplorer={onOpenExplorer}
          {onOpenBackupExplorer}
          onEdit={(t) => onEditCustomTarget && onEditCustomTarget(t)}
          onDelete={(t) => onDeleteCustomTarget && onDeleteCustomTarget(t)}
          {isBackingUp}
          {isDriveConnected}
          activeTargetName={activeRepoName}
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
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }

  .tabs-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    border-bottom: 1px solid var(--border-color);
    padding-bottom: 6px;
    gap: 10px;
    flex-wrap: wrap;
    flex-shrink: 0;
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
    padding: 4px 10px;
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

  .tab-item.needed-tab.active {
    border-color: var(--accent-amber);
    background: rgba(245, 158, 11, 0.12);
    color: #fbbf24;
  }

  .categories-filter-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    overflow-x: auto;
    padding-bottom: 2px;
    flex-shrink: 0;
  }

  .filter-label {
    display: flex;
    align-items: center;
    gap: 4px;
    color: var(--text-dim);
    font-size: 0.72rem;
    font-family: var(--font-mono);
    white-space: nowrap;
  }

  .filter-chips {
    display: flex;
    gap: 4px;
  }

  .cat-chip {
    background: var(--bg-surface);
    border: 1px solid var(--border-color);
    color: var(--text-dim);
    padding: 2px 8px;
    border-radius: var(--radius-sm);
    font-size: 0.7rem;
    font-family: var(--font-mono);
    cursor: pointer;
    transition: all 0.12s ease;
    white-space: nowrap;
  }

  .cat-chip:hover {
    color: var(--text-main);
    border-color: var(--border-hover);
  }

  .cat-chip.active {
    background: var(--bg-surface-elevated);
    border-color: var(--accent-blue);
    color: #60a5fa;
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
    flex-shrink: 0;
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

  .selection-detail {
    color: var(--text-dim);
    font-size: 0.72rem;
    margin-left: 4px;
  }

  .selection-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }

  .repo-table-container {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }

  .repo-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(310px, 1fr));
    gap: 10px;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding-right: 4px;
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
    flex: 1;
    min-height: 0;
    overflow-y: auto;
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
    max-width: 480px;
    margin-bottom: 12px;
  }

  .empty-actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
    justify-content: center;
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
