<script lang="ts">
  import { onMount, onDestroy } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen, type UnlistenFn } from '@tauri-apps/api/event';
  import Header from '$lib/components/Header.svelte';
  import RepoList from '$lib/components/RepoList.svelte';
  import SettingsModal from '$lib/components/SettingsModal.svelte';
  import LogViewerModal from '$lib/components/LogViewerModal.svelte';
  import BackupProgressBanner from '$lib/components/BackupProgressBanner.svelte';
  import type { AppConfig, MatchedRepo, LocalRepo, GitHubRepo, BackupResult, BackupProgressPayload } from '$lib/types';
  import '../app.css';

  let config: AppConfig = {
    scanPaths: [],
    backupDestination: '',
    githubToken: '',
    excludeForks: false,
    excludeArchived: false,
    customExcludePatterns: [],
    viewMode: 'grid'
  };

  let localRepos: LocalRepo[] = [];
  let githubRepos: GitHubRepo[] = [];
  let matchedRepos: MatchedRepo[] = [];
  let logs: string[] = [];

  let searchQuery: string = '';
  let isScanning: boolean = false;
  let isBackingUp: boolean = false;
  let isDriveConnected: boolean = true;
  let isSettingsOpen: boolean = false;
  let isLogsOpen: boolean = false;
  let toastMessage: string | null = null;
  let toastType: 'success' | 'error' | 'info' = 'info';

  let backupProgress: BackupProgressPayload | null = null;
  let unlistenProgress: UnlistenFn | null = null;

  function showToast(msg: string, type: 'success' | 'error' | 'info' = 'info') {
    toastMessage = msg;
    toastType = type;
    setTimeout(() => {
      if (toastMessage === msg) toastMessage = null;
    }, 4000);
  }

  async function checkDriveConnected(): Promise<boolean> {
    if (!config.backupDestination || !config.backupDestination.trim()) {
      isDriveConnected = false;
      return false;
    }
    try {
      isDriveConnected = await invoke<boolean>('check_path_exists', { path: config.backupDestination });
    } catch {
      isDriveConnected = false;
    }
    return isDriveConnected;
  }

  onMount(async () => {
    unlistenProgress = await listen<BackupProgressPayload>('backup-progress', (event) => {
      backupProgress = event.payload;
    });

    await loadSettings();
    await checkDriveConnected();
    await loadLocalCache();
    if (localRepos.length === 0) {
      await handleScanLocal();
    }
    if (config.githubToken) {
      await handleFetchGithub();
    }
  });

  onDestroy(() => {
    if (unlistenProgress) {
      unlistenProgress();
    }
  });

  async function loadSettings() {
    try {
      config = await invoke<AppConfig>('get_config');
      await checkDriveConnected();
    } catch (e) {
      console.error('設定の読み込みに失敗:', e);
    }
  }

  async function loadLocalCache() {
    try {
      const cached = await invoke<LocalRepo[]>('get_local_cache');
      if (cached && cached.length > 0) {
        localRepos = cached;
        await rematch();
      }
    } catch (e) {
      console.error('キャッシュ読み込みエラー:', e);
    }
  }

  async function saveSettings(newConfig: AppConfig) {
    try {
      await invoke('save_app_config', { config: newConfig });
      config = newConfig;
      showToast('設定を保存しました。', 'success');
      await checkDriveConnected();
      await rematch();
    } catch (e) {
      showToast(`設定保存エラー: ${e}`, 'error');
    }
  }

  async function handleViewModeChange(mode: 'grid' | 'compact' | 'table') {
    config = { ...config, viewMode: mode };
    try {
      await invoke('save_app_config', { config });
    } catch (e) {
      console.error('表示形式の保存に失敗:', e);
    }
  }

  async function handleScanLocal() {
    if (isScanning) return;
    isScanning = true;
    try {
      localRepos = await invoke<LocalRepo[]>('scan_local', { paths: config.scanPaths });
      await rematch();
      const offlineCount = localRepos.filter(r => r.gitStatusSummary === 'Offline').length;
      if (offlineCount > 0) {
        showToast(`${localRepos.length} 件を検出（非接続ドライブの ${offlineCount} 件のキャッシュを維持）。`, 'info');
      } else {
        showToast(`${localRepos.length} 件のローカルリポジトリを検出しました。`, 'info');
      }
    } catch (e) {
      showToast(`ローカル探査エラー: ${e}`, 'error');
    } finally {
      isScanning = false;
    }
  }

  async function handleFetchGithub() {
    if (isScanning) return;
    isScanning = true;
    try {
      githubRepos = await invoke<GitHubRepo[]>('fetch_github', {
        token: config.githubToken || null,
        excludeForks: config.excludeForks,
        excludeArchived: config.excludeArchived
      });
      await rematch();
      showToast(`${githubRepos.length} 件の GitHub リポジトリを取得しました。`, 'success');
    } catch (e: any) {
      showToast(`GitHub取得失敗: ${e}`, 'error');
    } finally {
      isScanning = false;
    }
  }

  async function rematch() {
    await checkDriveConnected();
    try {
      matchedRepos = await invoke<MatchedRepo[]>('match_all_repos', {
        githubRepos,
        localRepos,
        backupDest: config.backupDestination
      });
    } catch (e) {
      console.error('リポジトリ照合エラー:', e);
    }
  }

  async function handleBackupSingle(repo: MatchedRepo) {
    if (!config.backupDestination) {
      showToast('設定画面でバックアップ保存先ルートディレクトリを指定してください。', 'error');
      isSettingsOpen = true;
      return;
    }

    const driveOk = await checkDriveConnected();
    if (!driveOk) {
      showToast(`バックアップ保存先 (${config.backupDestination}) にアクセスできません。外付けドライブが接続されているか確認してください。`, 'error');
      return;
    }

    isBackingUp = true;
    backupProgress = {
      currentRepo: repo.name,
      currentIndex: 1,
      totalRepos: 1,
      step: '開始準備中...',
      isFinished: false,
      successCount: 0,
      failedCount: 0,
      skippedCount: 0
    };
    try {
      const res = await invoke<BackupResult>('backup_single_repo', {
        repo,
        backupDest: config.backupDestination,
        customExcludes: config.customExcludePatterns
      });

      if (res.skipped) {
        showToast(`${repo.name} は既に最新のためスキップしました。`, 'info');
      } else if (res.success) {
        showToast(`${repo.name} のバックアップが完了しました。${res.sourceFilesCopied > 0 ? `(${res.sourceFilesCopied}件更新)` : ''}`, 'success');
      } else {
        showToast(`${repo.name} バックアップ失敗: ${res.message}`, 'error');
      }
      await rematch();
    } catch (e) {
      showToast(`バックアップエラー: ${e}`, 'error');
      backupProgress = null;
    } finally {
      isBackingUp = false;
    }
  }

  async function handleBackupAll() {
    if (!config.backupDestination) {
      showToast('設定画面でバックアップ保存先ルートディレクトリを指定してください。', 'error');
      isSettingsOpen = true;
      return;
    }

    const driveOk = await checkDriveConnected();
    if (!driveOk) {
      showToast(`バックアップ保存先 (${config.backupDestination}) にアクセスできません。外付けドライブが接続されているか確認してください。`, 'error');
      return;
    }

    const targetRepos = matchedRepos.filter(r => r.needsBackup);
    if (targetRepos.length === 0) {
      showToast('バックアップが必要なリポジトリはありません（全件最新）。', 'info');
      return;
    }

    isBackingUp = true;
    backupProgress = {
      currentRepo: targetRepos[0].name,
      currentIndex: 1,
      totalRepos: targetRepos.length,
      step: '開始準備中...',
      isFinished: false,
      successCount: 0,
      failedCount: 0,
      skippedCount: 0
    };
    try {
      const results = await invoke<BackupResult[]>('backup_batch', {
        repos: targetRepos,
        backupDest: config.backupDestination,
        customExcludes: config.customExcludePatterns
      });

      const successCount = results.filter(r => r.success && !r.skipped).length;
      const skippedCount = results.filter(r => r.skipped).length;
      const failedCount = results.filter(r => !r.success).length;

      let msg = `${results.length} 件中 ${successCount} 件バックアップ完了`;
      if (skippedCount > 0) msg += ` (${skippedCount} 件スキップ)`;
      if (failedCount > 0) msg += ` [${failedCount} 件失敗]`;
      showToast(msg, failedCount > 0 ? 'error' : 'success');
      await rematch();
    } catch (e) {
      showToast(`一括バックアップエラー: ${e}`, 'error');
      backupProgress = null;
    } finally {
      isBackingUp = false;
    }
  }

  async function handleBackupSelected(selectedRepos: MatchedRepo[]) {
    if (!config.backupDestination) {
      showToast('設定画面でバックアップ保存先ルートディレクトリを指定してください。', 'error');
      isSettingsOpen = true;
      return;
    }

    const driveOk = await checkDriveConnected();
    if (!driveOk) {
      showToast(`バックアップ保存先 (${config.backupDestination}) にアクセスできません。外付けドライブが接続されているか確認してください。`, 'error');
      return;
    }

    if (selectedRepos.length === 0) {
      showToast('バックアップ対象のリポジトリが選択されていません。', 'info');
      return;
    }

    isBackingUp = true;
    backupProgress = {
      currentRepo: selectedRepos[0].name,
      currentIndex: 1,
      totalRepos: selectedRepos.length,
      step: '開始準備中...',
      isFinished: false,
      successCount: 0,
      failedCount: 0,
      skippedCount: 0
    };
    try {
      const results = await invoke<BackupResult[]>('backup_batch', {
        repos: selectedRepos,
        backupDest: config.backupDestination,
        customExcludes: config.customExcludePatterns
      });

      const successCount = results.filter(r => r.success && !r.skipped).length;
      const skippedCount = results.filter(r => r.skipped).length;
      const failedCount = results.filter(r => !r.success).length;

      let msg = `選択された ${results.length} 件中 ${successCount} 件バックアップ完了`;
      if (skippedCount > 0) msg += ` (${skippedCount} 件スキップ)`;
      if (failedCount > 0) msg += ` [${failedCount} 件失敗]`;
      showToast(msg, failedCount > 0 ? 'error' : 'success');
      await rematch();
    } catch (e) {
      showToast(`選択バックアップエラー: ${e}`, 'error');
      backupProgress = null;
    } finally {
      isBackingUp = false;
    }
  }

  async function handleOpenExplorer(path: string) {
    try {
      await invoke('open_in_explorer', { path });
    } catch (e) {
      showToast(`フォルダが開けません: ${e}`, 'error');
    }
  }

  async function refreshLogs() {
    try {
      logs = await invoke<string[]>('read_recent_logs', { backupDest: config.backupDestination });
    } catch (e) {
      logs = [`ログ読み込みエラー: ${e}`];
    }
  }

  async function handleOpenLogs() {
    isLogsOpen = true;
    await refreshLogs();
  }
</script>

<main class="app-layout">
  <Header 
    repos={matchedRepos}
    bind:searchQuery={searchQuery}
    backupDestination={config.backupDestination}
    {isScanning}
    {isBackingUp}
    {isDriveConnected}
    onScanLocal={handleScanLocal}
    onFetchGithub={handleFetchGithub}
    onBackupAll={handleBackupAll}
    onOpenSettings={() => isSettingsOpen = true}
    onOpenLogs={handleOpenLogs}
    onOpenExplorer={handleOpenExplorer}
  />

  <div class="content-container">
    {#if backupProgress}
      <BackupProgressBanner 
        progress={backupProgress} 
        onClose={() => backupProgress = null} 
      />
    {/if}

    <RepoList 
      repos={matchedRepos}
      {searchQuery}
      viewMode={config.viewMode || 'grid'}
      onViewModeChange={handleViewModeChange}
      onBackupSingle={handleBackupSingle}
      onBackupSelected={handleBackupSelected}
      onOpenExplorer={handleOpenExplorer}
      onOpenBackupExplorer={handleOpenExplorer}
      {isBackingUp}
      {isDriveConnected}
      activeRepoName={isBackingUp && backupProgress && !backupProgress.isFinished ? backupProgress.currentRepo : null}
      activeStep={isBackingUp && backupProgress && !backupProgress.isFinished ? backupProgress.step : null}
    />
  </div>

  {#if toastMessage}
    <div class="toast {toastType} geek-panel">
      <span>{toastMessage}</span>
    </div>
  {/if}

  <SettingsModal 
    {config}
    isOpen={isSettingsOpen}
    onClose={() => isSettingsOpen = false}
    onSave={saveSettings}
  />

  <LogViewerModal 
    {logs}
    isOpen={isLogsOpen}
    onClose={() => isLogsOpen = false}
    onRefresh={refreshLogs}
  />
</main>

<style>
  .app-layout {
    max-width: 1820px;
    margin: 0 auto;
    padding: 12px 20px;
    min-height: 100vh;
    display: flex;
    flex-direction: column;
  }

  .content-container {
    flex: 1;
  }

  .toast {
    position: fixed;
    bottom: 20px;
    right: 20px;
    padding: 10px 16px;
    border-radius: var(--radius-sm);
    font-family: var(--font-mono);
    font-size: 0.8rem;
    font-weight: 500;
    z-index: 200;
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.5);
    animation: slideUp 0.2s ease-out;
  }

  .toast.success {
    border-left: 3px solid var(--accent-green);
    color: #4ade80;
  }

  .toast.error {
    border-left: 3px solid var(--accent-red);
    color: #f87171;
  }

  .toast.info {
    border-left: 3px solid var(--accent-blue);
    color: #60a5fa;
  }

  @keyframes slideUp {
    from {
      opacity: 0;
      transform: translateY(8px);
    }
    to {
      opacity: 1;
      transform: translateY(0);
    }
  }
</style>
