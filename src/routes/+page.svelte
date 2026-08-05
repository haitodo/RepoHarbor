<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import Header from '$lib/components/Header.svelte';
  import RepoList from '$lib/components/RepoList.svelte';
  import SettingsModal from '$lib/components/SettingsModal.svelte';
  import LogViewerModal from '$lib/components/LogViewerModal.svelte';
  import type { AppConfig, MatchedRepo, LocalRepo, GitHubRepo, BackupResult } from '$lib/types';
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
  let isSettingsOpen: boolean = false;
  let isLogsOpen: boolean = false;
  let toastMessage: string | null = null;
  let toastType: 'success' | 'error' | 'info' = 'info';

  function showToast(msg: string, type: 'success' | 'error' | 'info' = 'info') {
    toastMessage = msg;
    toastType = type;
    setTimeout(() => {
      if (toastMessage === msg) toastMessage = null;
    }, 4000);
  }

  onMount(async () => {
    await loadSettings();
    await handleScanLocal();
    if (config.githubToken) {
      await handleFetchGithub();
    }
  });

  async function loadSettings() {
    try {
      config = await invoke<AppConfig>('get_config');
    } catch (e) {
      console.error('設定の読み込みに失敗:', e);
    }
  }

  async function saveSettings(newConfig: AppConfig) {
    try {
      await invoke('save_app_config', { config: newConfig });
      config = newConfig;
      showToast('設定を保存しました。', 'success');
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
      showToast(`${localRepos.length} 件のローカルリポジトリを検出しました。`, 'info');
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

    isBackingUp = true;
    try {
      const res = await invoke<BackupResult>('backup_single_repo', {
        repo,
        backupDest: config.backupDestination,
        customExcludes: config.customExcludePatterns
      });

      if (res.success) {
        showToast(`${repo.name} のバックアップが完了しました。`, 'success');
      } else {
        showToast(`${repo.name} バックアップ失敗: ${res.message}`, 'error');
      }
      await rematch();
    } catch (e) {
      showToast(`バックアップエラー: ${e}`, 'error');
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

    const targetRepos = matchedRepos.filter(r => r.needsBackup);
    if (targetRepos.length === 0) {
      showToast('バックアップが必要なリポジトリはありません。', 'info');
      return;
    }

    isBackingUp = true;
    try {
      const results = await invoke<BackupResult[]>('backup_batch', {
        repos: targetRepos,
        backupDest: config.backupDestination,
        customExcludes: config.customExcludePatterns
      });

      const successCount = results.filter(r => r.success).length;
      showToast(`${results.length} 件中 ${successCount} 件のバックアップを完了しました。`, 'success');
      await rematch();
    } catch (e) {
      showToast(`一括バックアップエラー: ${e}`, 'error');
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

  async function handleOpenLogs() {
    isLogsOpen = true;
    await refreshLogs();
  }

  async function refreshLogs() {
    try {
      logs = await invoke<string[]>('read_recent_logs', { backupDest: config.backupDestination });
    } catch (e) {
      logs = [`ログ読み込みエラー: ${e}`];
    }
  }
</script>

<main class="app-layout">
  <Header 
    repos={matchedRepos}
    bind:searchQuery={searchQuery}
    {isScanning}
    {isBackingUp}
    onScanLocal={handleScanLocal}
    onFetchGithub={handleFetchGithub}
    onBackupAll={handleBackupAll}
    onOpenSettings={() => isSettingsOpen = true}
    onOpenLogs={handleOpenLogs}
  />

  <div class="content-container">
    <RepoList 
      repos={matchedRepos}
      {searchQuery}
      viewMode={config.viewMode || 'grid'}
      onViewModeChange={handleViewModeChange}
      onBackupSingle={handleBackupSingle}
      onOpenExplorer={handleOpenExplorer}
      {isBackingUp}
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
    max-width: 1400px;
    margin: 0 auto;
    padding: 12px 16px;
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
