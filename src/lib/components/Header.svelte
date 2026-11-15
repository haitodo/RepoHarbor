<script lang="ts">
  import { 
    FolderSearch, 
    ArchiveRestore, 
    Settings, 
    FileText, 
    Search,
    RefreshCw, 
    Terminal,
    HardDrive,
    AlertTriangle,
    FolderPlus,
    FilePlus,
    Layers
  } from '@lucide/svelte';
  import type { MatchedRepo, CustomBackupTarget } from '#lib/types.ts';

  export let repos: MatchedRepo[] = [];
  export let customTargets: CustomBackupTarget[] = [];
  export let searchQuery: string = '';
  export let backupDestination: string = '';
  export let isScanning: boolean = false;
  export let isBackingUp: boolean = false;
  export let isDriveConnected: boolean = true;
  
  export let onScanLocal: () => void;
  export let onFetchGithub: () => void;
  export let onBackupAll: () => void;
  export let onOpenSettings: () => void;
  export let onOpenLogs: () => void;
  export let onOpenExplorer: ((path: string) => void) | undefined = undefined;
  export let onAddFolder: () => void;
  export let onAddFile: () => void;

  $: totalItems = repos.length + customTargets.length;
  $: gitNeedsBackup = repos.filter(r => r.needsBackup).length;
  $: targetNeedsBackup = customTargets.filter(t => t.enabled && t.needsBackup).length;
  $: totalNeedsBackup = gitNeedsBackup + targetNeedsBackup;
  $: needsGlobalDrive = gitNeedsBackup > 0 || customTargets.some(t => t.enabled && t.needsBackup && !t.customDestination?.trim());
</script>

<header class="header geek-panel">
  <div class="brand">
    <div class="logo-badge">
      <Terminal size={16} class="accent-icon" />
    </div>
    <div class="brand-text">
      <div class="title-row">
        <h1>RepoHarbor</h1>
        <span class="version-tag">v1.1.0</span>
        <span class="allinone-tag">All in One</span>
      </div>
      <span class="subtitle">Gitリポジトリ ＆ ファイル・フォルダ 差分バックアップ</span>
    </div>
  </div>

  <!-- バックアップ先ドライブ状態インジケーター -->
  <div class="drive-container">
    {#if backupDestination && backupDestination.trim()}
      <button 
        class="drive-pill" 
        class:connected={isDriveConnected} 
        class:disconnected={!isDriveConnected}
        on:click={() => isDriveConnected && onOpenExplorer && onOpenExplorer(backupDestination)}
        title={isDriveConnected ? `保存先フォルダを開く: ${backupDestination}` : `未接続: ${backupDestination}`}
      >
        <HardDrive size={12} class="drive-icon" />
        <span class="drive-path">{backupDestination}</span>
        <span class="status-indicator" class:online={isDriveConnected} title={isDriveConnected ? "ドライブ接続中" : "ドライブ未接続"}>
          {isDriveConnected ? "接続中" : "未接続"}
        </span>
      </button>
    {:else}
      <button class="drive-pill not-configured" on:click={onOpenSettings} title="設定画面で保存先を設定してください">
        <AlertTriangle size={12} class="drive-icon-warn" />
        <span class="drive-path">保存先未設定</span>
      </button>
    {/if}
  </div>

  <div class="search-container">
    <Search size={13} class="search-icon" />
    <input 
      type="text" 
      placeholder="対象を検索 (名前, パス, カテゴリ)..." 
      bind:value={searchQuery}
    />
  </div>

  <div class="stats-summary">
    <div class="stat-pill" title="総バックアップ登録数">
      <span class="stat-label">全件</span>
      <span class="stat-val">{totalItems}</span>
    </div>
    <div class="stat-pill needed" title="要差分バックアップ">
      <span class="stat-label">要保存</span>
      <span class="stat-val">{totalNeedsBackup}</span>
    </div>
    <div class="stat-pill git" title="Gitリポジトリ">
      <span class="stat-label">Git</span>
      <span class="stat-val">{repos.length}</span>
    </div>
    <div class="stat-pill files" title="登録ファイル・フォルダ">
      <span class="stat-label">Files</span>
      <span class="stat-val">{customTargets.length}</span>
    </div>
  </div>

  <div class="actions">
    <!-- 新規ターゲット追加ボタン群 -->
    <button class="btn btn-secondary btn-add" on:click={onAddFolder} title="フォルダをバックアップ対象に追加">
      <FolderPlus size={13} />
      <span>+ フォルダ</span>
    </button>

    <button class="btn btn-secondary btn-add" on:click={onAddFile} title="ファイルをバックアップ対象に追加">
      <FilePlus size={13} />
      <span>+ ファイル</span>
    </button>

    <button class="btn btn-secondary" on:click={onScanLocal} disabled={isScanning || isBackingUp} title="ローカルGitリポジトリを再探査">
      {#if isScanning}
        <RefreshCw size={13} class="spin" />
      {:else}
        <FolderSearch size={13} />
      {/if}
      <span>スキャン</span>
    </button>

    <button class="btn btn-secondary" on:click={onFetchGithub} disabled={isScanning || isBackingUp} title="GitHubからリポジトリ一覧を取得">
      <svg xmlns="http://www.w3.org/2000/svg" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 22v-4a4.8 4.8 0 0 0-1-3.5c3 0 6-2 6-5.5.08-1.25-.27-2.48-1-3.5.28-1.15.28-2.35 0-3.5 0 0-1 0-3 1.5-2.64-.5-5.36-.5-8 0C6 2 5 2 5 2c-.3 1.15-.3 2.35 0 3.5A5.403 5.403 0 0 0 4 9c0 3.5 3 5.5 6 5.5-.39.49-.68 1.05-.85 1.65-.17.6-.22 1.23-.15 1.85v4"/><path d="M9 18c-4.51 2-5-2-7-2"/></svg>
      <span>GitHub</span>
    </button>

    <button class="btn btn-primary" on:click={onBackupAll} disabled={isScanning || isBackingUp || totalNeedsBackup === 0 || (needsGlobalDrive && !isDriveConnected)} title={(needsGlobalDrive && !isDriveConnected) ? "共通バックアップ先のドライブが未接続です" : "要バックアップの全対象を一括差分保存"}>
      {#if isBackingUp}
        <RefreshCw size={13} class="spin" />
        <span>差分保存中...</span>
      {:else}
        <ArchiveRestore size={13} />
        <span>一括差分保存 ({totalNeedsBackup})</span>
      {/if}
    </button>

    <button class="btn-icon" on:click={onOpenLogs} title="実行ログを参照">
      <FileText size={15} />
    </button>

    <button class="btn-icon" on:click={onOpenSettings} title="設定を開く">
      <Settings size={15} />
    </button>
  </div>
</header>

<style>
  .header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 8px 12px;
    margin-bottom: 12px;
    gap: 12px;
    background: var(--bg-surface);
    flex-wrap: wrap;
    flex-shrink: 0;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .logo-badge {
    width: 30px;
    height: 30px;
    border-radius: var(--radius-sm);
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    display: flex;
    align-items: center;
    justify-content: center;
  }

  :global(.accent-icon) {
    color: var(--accent-cyan);
  }

  .brand-text {
    display: flex;
    flex-direction: column;
  }

  .title-row {
    display: flex;
    align-items: center;
    gap: 5px;
  }

  .brand-text h1 {
    font-family: var(--font-mono);
    font-size: 0.98rem;
    font-weight: 700;
    color: var(--text-main);
    letter-spacing: -0.02em;
  }

  .version-tag {
    font-family: var(--font-mono);
    font-size: 0.65rem;
    padding: 1px 4px;
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    border-radius: 3px;
    color: var(--text-muted);
  }

  .allinone-tag {
    font-family: var(--font-mono);
    font-size: 0.64rem;
    padding: 1px 5px;
    background: rgba(35, 197, 94, 0.12);
    border: 1px solid rgba(35, 197, 94, 0.35);
    border-radius: 3px;
    color: #4ade80;
    font-weight: 600;
  }

  .subtitle {
    font-size: 0.68rem;
    color: var(--text-dim);
  }

  .drive-container {
    display: flex;
    align-items: center;
  }

  .drive-pill {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 8px;
    border-radius: var(--radius-sm);
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    font-family: var(--font-mono);
    font-size: 0.72rem;
    color: var(--text-muted);
    cursor: pointer;
    transition: all 0.12s ease;
    max-width: 260px;
  }

  .drive-pill:hover {
    border-color: var(--border-hover);
    color: var(--text-main);
  }

  .drive-pill.connected {
    border-color: rgba(35, 197, 94, 0.3);
  }

  .drive-pill.disconnected {
    border-color: rgba(239, 68, 68, 0.4);
    background: rgba(239, 68, 68, 0.06);
  }

  .drive-pill.not-configured {
    border-color: rgba(245, 158, 11, 0.4);
    background: rgba(245, 158, 11, 0.06);
  }

  :global(.drive-icon) {
    color: var(--accent-cyan);
    flex-shrink: 0;
  }

  :global(.drive-icon-warn) {
    color: var(--accent-amber);
    flex-shrink: 0;
  }

  .drive-path {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--text-main);
  }

  .status-indicator {
    padding: 1px 4px;
    border-radius: 2px;
    font-size: 0.64rem;
    flex-shrink: 0;
    background: rgba(239, 68, 68, 0.15);
    color: #f87171;
  }

  .status-indicator.online {
    background: rgba(35, 197, 94, 0.15);
    color: #4ade80;
  }

  .search-container {
    position: relative;
    flex: 1;
    max-width: 260px;
    min-width: 180px;
  }

  :global(.search-icon) {
    position: absolute;
    left: 8px;
    top: 50%;
    transform: translateY(-50%);
    color: var(--text-dim);
  }

  .search-container input {
    width: 100%;
    padding: 5px 8px 5px 26px;
    background: var(--bg-input);
    border: 1px solid var(--border-color);
    border-radius: var(--radius-sm);
    color: var(--text-main);
    font-family: var(--font-mono);
    font-size: 0.78rem;
    outline: none;
  }

  .search-container input:focus {
    border-color: var(--accent-blue);
  }

  .stats-summary {
    display: flex;
    gap: 5px;
  }

  .stat-pill {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 2px 7px;
    border-radius: var(--radius-sm);
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    font-family: var(--font-mono);
    font-size: 0.72rem;
  }

  .stat-label {
    color: var(--text-dim);
  }

  .stat-val {
    font-weight: 700;
    color: var(--text-main);
  }

  .needed .stat-val { color: var(--accent-purple); }
  .git .stat-val { color: #38bdf8; }
  .files .stat-val { color: #a78bfa; }

  .actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .btn-add {
    color: #38bdf8;
    border-color: rgba(56, 189, 248, 0.3);
  }

  .btn-add:hover:not(:disabled) {
    border-color: #38bdf8;
    background: rgba(56, 189, 248, 0.1);
  }

  :global(.spin) {
    animation: spin 1s linear infinite;
  }

  @keyframes spin {
    from { transform: rotate(0deg); }
    to { transform: rotate(360deg); }
  }
</style>

