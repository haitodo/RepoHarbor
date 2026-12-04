<script lang="ts">
  import RepoCard from './RepoCard.svelte';
  import RepoTableRow from './RepoTableRow.svelte';
  import CustomTargetCard from './CustomTargetCard.svelte';
  import CustomTargetTableRow from './CustomTargetTableRow.svelte';
  import type { MatchedRepo, CustomBackupTarget, SortOption, LibraryView } from '#lib/types.ts';
  import { 
    Archive,
    Search,
    LayoutGrid, 
    Grid, 
    List, 
    Play, 
    X, 
    ArrowUpDown, 
    CheckCircle2,
    Tag
  } from '@lucide/svelte';

  export let repos: MatchedRepo[] = [];
  export let customTargets: CustomBackupTarget[] = [];
  export let userCategories: string[] = [];
  export let searchQuery: string = '';
  export let onBackupSingle: (repo: MatchedRepo) => void;
  export let onLinkBackup: (repo: MatchedRepo) => void;
  export let onEditRepo: (repo: MatchedRepo) => void;
  export let hasAvailableBackups: boolean;
  export let onOpenExplorer: (path: string) => void;
  export let onOpenBackupExplorer: ((path: string) => void) | undefined = undefined;
  export let onBackupSelected: ((repos: MatchedRepo[]) => void) | undefined = undefined;
  export let onBackupCustomTarget: ((target: CustomBackupTarget) => void) | undefined = undefined;
  export let onEditCustomTarget: ((target: CustomBackupTarget) => void) | undefined = undefined;
  export let onDeleteCustomTarget: ((target: CustomBackupTarget) => void) | undefined = undefined;
  export let onBackupSelectedUnified: ((selectedRepos: MatchedRepo[], selectedTargets: CustomBackupTarget[]) => void) | undefined = undefined;
  export let isBackingUp: boolean = false;
  export let isDriveConnected: boolean = true;
  export let activeId: string | null = null;
  export let activeStep: string | null = null;

  type ViewMode = 'grid' | 'compact' | 'table';
  export let viewMode: ViewMode = 'grid';
  export let onViewModeChange: ((mode: ViewMode) => void) | undefined = undefined;

  export let activeTab: LibraryView = 'all';
  export let activeCategory: string = 'all';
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

  $: hasFilters = Boolean(searchQuery.trim()) || activeCategory !== 'all';
  $: needsGlobalSelection = repos.some(r => selectedRepoIds.has(r.id)) ||
    customTargets.some(t => selectedTargetIds.has(t.id) && !t.customDestination?.trim());
</script>

<div class="repo-list-container">
  <!-- 大分類タブバー -->
  <div class="tabs-bar">
    <div class="list-title"><h2>{activeTab === 'all' ? 'バックアップ対象' : '対象一覧'}</h2><span>{totalFilteredCount}</span></div>
    <div class="toolbar-right">
      <label class="sort-box"><Tag size={13}/><select bind:value={activeCategory} class="sort-select" aria-label="カテゴリで絞り込み">
        {#each allCategories as cat}<option value={cat}>{getCategoryLabel(cat)}</option>{/each}
      </select></label>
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
          disabled={isBackingUp || (needsGlobalSelection && !isDriveConnected)}
          title={needsGlobalSelection && !isDriveConnected ? "保存先ドライブが未接続です" : "選択した全対象を一括差分バックアップ"}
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
      <div class="empty-art" aria-hidden="true"><span></span><i></i><b>
        {#if hasFilters}<Search size={25}/>{:else if activeTab === 'needed'}<CheckCircle2 size={26}/>{:else}<Archive size={26}/>{/if}
      </b></div>
      {#if hasFilters}
        <p class="empty-title">条件に一致する対象がありません</p>
        <button class="btn btn-secondary" on:click={() => { searchQuery = ''; activeCategory = 'all'; }}>絞り込みを解除</button>
      {:else if activeTab === 'needed'}
        <p class="empty-title">バックアップが必要な対象はありません</p>
      {:else}
        <p class="empty-title">{activeTab === 'git' ? 'リポジトリがありません' : activeTab === 'custom' ? 'ファイル・フォルダがありません' : '最初のバックアップ対象を追加しましょう'}</p>
        <p class="empty-sub">{activeTab === 'git' ? 'ローカルをスキャンするか、GitHub から取得してください。' : 'フォルダやファイルを追加すると、ここでバックアップを管理できます。'}</p>
      {/if}
    </div>
  {:else if viewMode === 'table'}
    <div class="repo-table-container geek-panel">
      <table class="repo-table">
        <colgroup>
          <col class="col-select"/><col class="col-name"/><col class="col-status"/><col class="col-type"/>
          <col class="col-source"/><col class="col-path"/><col class="col-details"/>
          <col class="col-policy"/><col class="col-update"/><col class="col-date"/><col class="col-date"/><col class="col-actions"/>
        </colgroup>
        <thead>
          <tr>
            <th class="col-select">
              <input 
                type="checkbox" 
                checked={allFilteredSelected}
                class="header-checkbox"
                on:change={toggleSelectAllFiltered}
                title="表示中の全選択 / 解除"
                aria-label="表示中の全選択 / 解除"
              />
            </th>
            <th class="col-name clickable-header" title="対象名" on:click={() => toggleSort('name-asc')}>
              <span>対象名</span>
              {#if sortBy === 'name-asc'}<span class="sort-arrow">▲</span>{:else if sortBy === 'name-desc'}<span class="sort-arrow">▼</span>{/if}
            </th>
            <th class="col-status clickable-header" title="同期ステータス" on:click={() => toggleSort('needs-backup')}>
              <span>同期状態</span>
              {#if sortBy === 'needs-backup'}<span class="sort-arrow">▼</span>{/if}
            </th>
            <th class="col-type" title="種別 / Git の状態">種別 / Git</th>
            <th class="col-source" title="カテゴリ / ソース">分類</th>
            <th class="col-path" title="コピー元のパス">パス</th>
            <th class="col-details" title="ファイル詳細 / コミット SHA">詳細 / SHA</th>
            <th class="col-policy">削除の反映</th>
            <th class="col-update clickable-header" title="更新対象の最終バックアップ日時で並べ替え" on:click={() => toggleSort('backup-desc')}>
              <span>更新対象</span>
              {#if sortBy === 'backup-desc'}<span class="sort-arrow">▼</span>{:else if sortBy === 'backup-asc'}<span class="sort-arrow">▲</span>{/if}
            </th>
            <th class="col-date">ローカル最終保存</th>
            <th class="col-date">ミラー最終取得</th>
            <th class="col-actions">操作</th>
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
              {onLinkBackup} {onEditRepo} canLink={hasAvailableBackups && !!repo.localPath && repo.localGitStatus !== 'Offline'}
              onOpenExplorer={onOpenExplorer}
              {onOpenBackupExplorer}
              {isBackingUp}
              {isDriveConnected}
              {activeId}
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
              {activeId}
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
          {onLinkBackup} {onEditRepo} canLink={hasAvailableBackups && !!repo.localPath && repo.localGitStatus !== 'Offline'}
          onOpenExplorer={onOpenExplorer}
          {onOpenBackupExplorer}
          {isBackingUp}
          {isDriveConnected}
          {activeId}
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
          {activeId}
          {activeStep}
          compact={viewMode === 'compact'}
        />
      {/each}
    </div>
  {/if}
</div>

<style>
  .repo-list-container {
    margin-top: 29px;
    min-width: 0;
    container: library / inline-size;
  }

  .tabs-bar, .toolbar-right, .list-title, .selection-info, .selection-actions, .sort-box, .view-mode-toggle {
    display: flex;
    align-items: center;
  }

  .tabs-bar {
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    margin-bottom: 15px;
  }

  .list-title {
    gap: 8px;
  }

  .list-title h2 {
    font-size: 18px;
    letter-spacing: -.035em;
    font-weight: 640;
  }

  .list-title span {
    border-radius: 7px;
    background: var(--bg-surface-elevated);
    padding: 1px 7px;
    color: var(--text-muted);
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }

  .toolbar-right {
    gap: 7px;
    flex-wrap: wrap;
  }

  .sort-box, .view-mode-toggle {
    height: 32px;
    border: 1px solid var(--border-color);
    border-radius: 8px;
    background: var(--bg-surface);
    color: var(--text-muted);
  }

  .sort-box {
    padding: 0 7px;
    gap: 5px;
  }

  .sort-select {
    color: var(--text-muted);
    font: inherit;
    font-size: 12px;
    border: 0;
    background: transparent;
    cursor: pointer;
    max-width: 130px;
  }

  .sort-select option {
    background: var(--bg-surface);
  }

  .view-mode-toggle {
    padding: 2px;
    gap: 1px;
  }

  .mode-btn {
    padding: 5px 7px;
    border: 0;
  }

  .mode-btn.active {
    background: #48434e;
    color: #f0e8f8;
  }

  .selection-bar {
    display: flex;
    justify-content: space-between;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding: 10px 14px;
    margin-bottom: 12px;
    background: #322d39;
    border-color: #51445e;
  }

  .selection-info, .selection-actions {
    gap: 7px;
    flex-wrap: wrap;
    font-size: 12px;
  }

  .selection-detail {
    color: var(--text-dim);
  }

  .repo-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(295px, 100%), 1fr));
    gap: 12px;
  }

  .repo-grid.dense {
    grid-template-columns: repeat(auto-fill, minmax(min(244px, 100%), 1fr));
    gap: 8px;
  }

  .empty-state {
    min-height: 215px;
    text-align: center;
    display: flex;
    align-items: center;
    justify-content: center;
    flex-direction: column;
    gap: 8px;
    padding: 30px 20px;
    background: var(--bg-surface);
  }

  .empty-art {
    width: 66px;
    height: 62px;
    position: relative;
    margin-bottom: 8px;
  }

  .empty-art span, .empty-art i, .empty-art b {
    position: absolute;
    inset: 9px 9px 7px;
    border: 1px solid #504b58;
    border-radius: 12px;
    background: #302e34;
  }

  .empty-art span {
    transform: translate(-7px, -3px) rotate(-13deg);
  }

  .empty-art i {
    transform: translate(6px, -3px) rotate(12deg);
  }

  .empty-art b {
    display: grid;
    place-items: center;
    background: #3c3644;
    color: #cab5de;
  }

  .empty-title {
    font-size: 15px;
    font-weight: 620;
  }

  .empty-sub {
    color: var(--text-dim);
    font-size: 12px;
    line-height: 1.65;
  }

  .clickable-header, .header-checkbox {
    cursor: pointer;
  }

  .sort-arrow {
    color: var(--lavender);
  }

  @media (max-width: 600px) {
    .toolbar-right {
      gap: 4px;
    }

    .sort-select {
      max-width: 96px;
    }
  }
</style>
