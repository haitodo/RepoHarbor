<script lang="ts">
  import { onMount, onDestroy } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen, type UnlistenFn } from '@tauri-apps/api/event';
  import Header from '#lib/components/Header.svelte';
  import RepoList from '#lib/components/RepoList.svelte';
  import SettingsModal from '#lib/components/SettingsModal.svelte';
  import TargetEditModal from '#lib/components/TargetEditModal.svelte';
  import LogViewerModal from '#lib/components/LogViewerModal.svelte';
  import BackupProgressBanner from '#lib/components/BackupProgressBanner.svelte';
  import type { 
    AppConfig, 
    MatchedRepo, 
    LocalRepo, 
    GitHubRepo, 
    BackupResult, 
    BackupProgressPayload,
    CustomBackupTarget
  } from '#lib/types.ts';
  import '../app.css';

  let config: AppConfig = {
    scanPaths: [],
    backupDestination: '',
    githubToken: '',
    excludeForks: false,
    excludeArchived: false,
    customExcludePatterns: [],
    viewMode: 'grid',
    customTargets: []
  };

  let localRepos: LocalRepo[] = [];
  let githubRepos: GitHubRepo[] = [];
  let matchedRepos: MatchedRepo[] = [];
  let customTargets: CustomBackupTarget[] = [];
  let logs: string[] = [];

  let searchQuery: string = '';
  let isScanningLocal: boolean = false;
  let isScanningGithub: boolean = false;
  $: isScanning = isScanningLocal || isScanningGithub;
  let isBackingUp: boolean = false;
  let isDriveConnected: boolean = true;
  let isSettingsOpen: boolean = false;
  let isLogsOpen: boolean = false;
  let isTargetEditOpen: boolean = false;
  let editingTarget: CustomBackupTarget | null = null;
  let defaultTargetType: 'folder' | 'file' = 'folder';

  let toastMessage: string | null = null;
  let toastType: 'success' | 'error' | 'info' = 'info';

  let backupProgress: BackupProgressPayload | null = null;
  let unlistenProgress: UnlistenFn | null = null;

  function showToast(msg: string, type: 'success' | 'error' | 'info' = 'info') {
    toastMessage = msg;
    toastType = type;
    setTimeout(() => {
      if (toastMessage === msg) toastMessage = null;
    }, 4500);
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
    await loadLocalCache();

    const tasks: Promise<any>[] = [
      handleScanLocal(),
      checkCustomTargetsStatus()
    ];
    if (config.githubToken) {
      tasks.push(handleFetchGithub());
    }

    await Promise.allSettled(tasks);
    await rematch();
  });

  onDestroy(() => {
    if (unlistenProgress) {
      unlistenProgress();
    }
  });

  async function loadSettings() {
    try {
      config = await invoke<AppConfig>('get_config');
      customTargets = config.customTargets || [];
      await checkDriveConnected();
    } catch (e) {
      console.error('設定の読み込みに失敗:', e);
    }
  }

  async function checkCustomTargetsStatus() {
    try {
      customTargets = await invoke<CustomBackupTarget[]>('check_custom_targets_status', {
        backupDest: config.backupDestination || ''
      });
      config = { ...config, customTargets };
    } catch (e) {
      console.error('カスタムターゲット変更確認エラー:', e);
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
    const mergedConfig: AppConfig = {
      ...newConfig,
      customTargets: customTargets.length > 0 ? customTargets : (config.customTargets || []),
      viewMode: config.viewMode || 'grid'
    };
    try {
      await invoke('save_app_config', { config: mergedConfig });
      config = mergedConfig;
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
    if (isScanningLocal) return;
    isScanningLocal = true;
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
      isScanningLocal = false;
    }
  }

  async function handleFetchGithub() {
    if (isScanningGithub) return;
    isScanningGithub = true;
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
      isScanningGithub = false;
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

  function handleAddFolder() {
    defaultTargetType = 'folder';
    editingTarget = null;
    isTargetEditOpen = true;
  }

  function handleAddFile() {
    defaultTargetType = 'file';
    editingTarget = null;
    isTargetEditOpen = true;
  }

  function handleEditCustomTarget(target: CustomBackupTarget) {
    editingTarget = target;
    isTargetEditOpen = true;
  }

  async function handleDeleteCustomTarget(target: CustomBackupTarget) {
    if (!confirm(`「${target.name}」をバックアップ対象から削除しますか？\n（バックアップ済みのファイルは削除されません）`)) {
      return;
    }
    customTargets = customTargets.filter(t => t.id !== target.id);
    config = { ...config, customTargets };
    try {
      await invoke('save_app_config', { config });
      showToast(`「${target.name}」を削除しました。`, 'info');
    } catch (e) {
      showToast(`設定保存エラー: ${e}`, 'error');
    }
  }

  async function handleSaveCustomTarget(savedTarget: CustomBackupTarget) {
    const existingIndex = customTargets.findIndex(t => t.id === savedTarget.id);
    if (existingIndex >= 0) {
      customTargets[existingIndex] = savedTarget;
    } else {
      customTargets = [...customTargets, savedTarget];
    }
    customTargets = [...customTargets];
    config = { ...config, customTargets };

    try {
      await invoke('save_app_config', { config });
      showToast(`「${savedTarget.name}」を登録・保存しました。`, 'success');
      await checkCustomTargetsStatus();
    } catch (e) {
      showToast(`設定保存エラー: ${e}`, 'error');
    }
  }

  async function handleUpdateUserCategories(newCategories: string[]) {
    config = { ...config, userCategories: newCategories };
    try {
      await invoke('save_app_config', { config });
    } catch (e) {
      console.error('カテゴリ更新保存エラー:', e);
    }
  }

  async function handleBackupSingleCustomTarget(target: CustomBackupTarget) {
    const hasCustom = !!(target.customDestination && target.customDestination.trim());
    if (!hasCustom && !config.backupDestination) {
      showToast('設定画面で共通バックアップ保存先ルートディレクトリを指定するか、対象の個別保存先を設定してください。', 'error');
      isSettingsOpen = true;
      return;
    }

    if (!hasCustom) {
      const driveOk = await checkDriveConnected();
      if (!driveOk) {
        showToast(`共通バックアップ保存先 (${config.backupDestination}) にアクセスできません。外付けドライブが接続されているか確認してください。`, 'error');
        return;
      }
    }

    isBackingUp = true;
    backupProgress = {
      currentRepo: target.name,
      currentIndex: 1,
      totalRepos: 1,
      step: '差分検査準備中...',
      isFinished: false,
      successCount: 0,
      failedCount: 0,
      skippedCount: 0,
      filesChecked: 0,
      filesSkipped: 0,
      filesCopied: 0,
      bytesTransferred: 0
    };

    try {
      const res = await invoke<BackupResult>('backup_single_custom_target', {
        target,
        backupDest: config.backupDestination || ''
      });

      if (res.skipped) {
        showToast(`${target.name}: 差分なし（全件メタデータ一致のためI/Oゼロでスキップ）。`, 'info');
      } else if (res.success) {
        showToast(`${target.name} の差分バックアップ完了！ (${res.sourceFilesCopied}件更新 / ${res.filesSkipped || 0}件I/O節約)`, 'success');
      } else {
        showToast(`${target.name} バックアップ失敗: ${res.message}`, 'error');
      }
      await checkCustomTargetsStatus();
    } catch (e) {
      showToast(`バックアップエラー: ${e}`, 'error');
      backupProgress = null;
    } finally {
      isBackingUp = false;
    }
  }

  async function handleBackupAll() {
    const targetRepos = matchedRepos.filter(r => r.needsBackup);
    const targetCustoms = customTargets.filter(t => t.enabled && t.needsBackup);
    const totalCount = targetRepos.length + targetCustoms.length;

    if (totalCount === 0) {
      showToast('バックアップが必要な対象はありません（全件最新）。', 'info');
      return;
    }

    const needsGlobal = targetRepos.length > 0 || targetCustoms.some(t => !t.customDestination || !t.customDestination.trim());
    if (needsGlobal) {
      if (!config.backupDestination) {
        showToast('設定画面で共通バックアップ保存先ルートディレクトリを指定してください。', 'error');
        isSettingsOpen = true;
        return;
      }

      const driveOk = await checkDriveConnected();
      if (!driveOk) {
        showToast(`共通バックアップ保存先 (${config.backupDestination}) にアクセスできません。外付けドライブが接続されているか確認してください。`, 'error');
        return;
      }
    }

    isBackingUp = true;
    backupProgress = {
      currentRepo: targetRepos[0]?.name || targetCustoms[0]?.name || '',
      currentIndex: 1,
      totalRepos: totalCount,
      step: '開始準備中...',
      isFinished: false,
      successCount: 0,
      failedCount: 0,
      skippedCount: 0
    };

    try {
      let totalSuccess = 0;
      let totalSkipped = 0;
      let totalFailed = 0;

      // 1. Git リポジトリの一括バックアップ
      if (targetRepos.length > 0) {
        const repoResults = await invoke<BackupResult[]>('backup_batch', {
          repos: targetRepos,
          backupDest: config.backupDestination,
          customExcludes: config.customExcludePatterns
        });
        totalSuccess += repoResults.filter(r => r.success && !r.skipped).length;
        totalSkipped += repoResults.filter(r => r.skipped).length;
        totalFailed += repoResults.filter(r => !r.success).length;
      }

      // 2. カスタムターゲットの一括バックアップ
      if (targetCustoms.length > 0) {
        const customResults = await invoke<BackupResult[]>('backup_custom_targets_batch', {
          targets: targetCustoms,
          backupDest: config.backupDestination || ''
        });
        totalSuccess += customResults.filter(r => r.success && !r.skipped).length;
        totalSkipped += customResults.filter(r => r.skipped).length;
        totalFailed += customResults.filter(r => !r.success).length;
      }

      let msg = `一括差分保存完了: ${totalCount} 件中 ${totalSuccess} 件更新`;
      if (totalSkipped > 0) msg += ` (${totalSkipped} 件スキップ)`;
      if (totalFailed > 0) msg += ` [${totalFailed} 件失敗]`;
      showToast(msg, totalFailed > 0 ? 'error' : 'success');

      await rematch();
      await checkCustomTargetsStatus();
    } catch (e) {
      showToast(`一括差分保存エラー: ${e}`, 'error');
      backupProgress = null;
    } finally {
      isBackingUp = false;
    }
  }

  async function handleBackupSelectedUnified(selectedRepos: MatchedRepo[], selectedCustoms: CustomBackupTarget[]) {
    const totalCount = selectedRepos.length + selectedCustoms.length;
    if (totalCount === 0) {
      showToast('バックアップ対象が選択されていません。', 'info');
      return;
    }

    const needsGlobal = selectedRepos.length > 0 || selectedCustoms.some(t => !t.customDestination || !t.customDestination.trim());
    if (needsGlobal) {
      if (!config.backupDestination) {
        showToast('設定画面で共通バックアップ保存先ルートディレクトリを指定してください。', 'error');
        isSettingsOpen = true;
        return;
      }

      const driveOk = await checkDriveConnected();
      if (!driveOk) {
        showToast(`共通バックアップ保存先 (${config.backupDestination}) にアクセスできません。外付けドライブが接続されているか確認してください。`, 'error');
        return;
      }
    }

    isBackingUp = true;
    backupProgress = {
      currentRepo: selectedRepos[0]?.name || selectedCustoms[0]?.name || '',
      currentIndex: 1,
      totalRepos: totalCount,
      step: '選択差分保存の準備中...',
      isFinished: false,
      successCount: 0,
      failedCount: 0,
      skippedCount: 0
    };

    try {
      let totalSuccess = 0;
      let totalSkipped = 0;
      let totalFailed = 0;

      if (selectedRepos.length > 0) {
        const repoResults = await invoke<BackupResult[]>('backup_batch', {
          repos: selectedRepos,
          backupDest: config.backupDestination,
          customExcludes: config.customExcludePatterns
        });
        totalSuccess += repoResults.filter(r => r.success && !r.skipped).length;
        totalSkipped += repoResults.filter(r => r.skipped).length;
        totalFailed += repoResults.filter(r => !r.success).length;
      }

      if (selectedCustoms.length > 0) {
        const customResults = await invoke<BackupResult[]>('backup_custom_targets_batch', {
          targets: selectedCustoms,
          backupDest: config.backupDestination
        });
        totalSuccess += customResults.filter(r => r.success && !r.skipped).length;
        totalSkipped += customResults.filter(r => r.skipped).length;
        totalFailed += customResults.filter(r => !r.success).length;
      }

      let msg = `選択 ${totalCount} 件中 ${totalSuccess} 件差分保存完了`;
      if (totalSkipped > 0) msg += ` (${totalSkipped} 件スキップ)`;
      if (totalFailed > 0) msg += ` [${totalFailed} 件失敗]`;
      showToast(msg, totalFailed > 0 ? 'error' : 'success');

      await rematch();
      await checkCustomTargetsStatus();
    } catch (e) {
      showToast(`選択差分保存エラー: ${e}`, 'error');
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
    {customTargets}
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
    onAddFolder={handleAddFolder}
    onAddFile={handleAddFile}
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
      {customTargets}
      userCategories={config.userCategories || []}
      {searchQuery}
      viewMode={config.viewMode || 'grid'}
      onViewModeChange={handleViewModeChange}
      onBackupSingle={handleBackupSingle}
      onBackupSelected={(repos) => handleBackupSelectedUnified(repos, [])}
      onBackupCustomTarget={handleBackupSingleCustomTarget}
      onEditCustomTarget={handleEditCustomTarget}
      onDeleteCustomTarget={handleDeleteCustomTarget}
      onBackupSelectedUnified={handleBackupSelectedUnified}
      onOpenExplorer={handleOpenExplorer}
      onOpenBackupExplorer={handleOpenExplorer}
      onAddFolder={handleAddFolder}
      onAddFile={handleAddFile}
      onScanLocal={handleScanLocal}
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

  {#if isTargetEditOpen}
    <TargetEditModal 
      isOpen={isTargetEditOpen}
      target={editingTarget}
      defaultType={defaultTargetType}
      globalBackupDest={config.backupDestination}
      userCategories={config.userCategories || []}
      onUpdateCategories={handleUpdateUserCategories}
      onClose={() => isTargetEditOpen = false}
      onSave={handleSaveCustomTarget}
    />
  {/if}

  {#if isSettingsOpen}
    <SettingsModal 
      {config}
      isOpen={isSettingsOpen}
      onClose={() => isSettingsOpen = false}
      onSave={saveSettings}
    />
  {/if}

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
    height: 100vh;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    box-sizing: border-box;
  }

  .content-container {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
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
