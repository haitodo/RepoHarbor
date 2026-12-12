<script lang="ts">
  import { onMount, onDestroy } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen, type UnlistenFn } from '@tauri-apps/api/event';
  import Sidebar from '#lib/components/Sidebar.svelte';
  import type { LibraryView } from '#lib/types.ts';
  import Header from '#lib/components/Header.svelte';
  import RepoList from '#lib/components/RepoList.svelte';
  import BackupLinkDialog from '#lib/components/BackupLinkDialog.svelte';
  import SyncPreviewDialog from '#lib/components/SyncPreviewDialog.svelte';
  import SettingsModal from '#lib/components/SettingsModal.svelte';
  import TargetEditModal from '#lib/components/TargetEditModal.svelte';
  import RepoSettingsDialog from '#lib/components/RepoSettingsDialog.svelte';
  import LogViewerModal from '#lib/components/LogViewerModal.svelte';
  import BackupProgressBanner from '#lib/components/BackupProgressBanner.svelte';
  import type { 
    AppConfig, 
    MatchedRepo, 
    LocalRepo, 
    GitHubRepo, 
    BackupResult, 
    BackupProgressPayload,
    CustomBackupTarget, BackupChoice, ExistingBackup, RepositoryList, SyncPreview, RetentionChange
  } from '#lib/types.ts';
  import '../app.css';

  let config: AppConfig = {
    scanPaths: [],
    backupDestination: '',
    githubToken: '',
    excludeForks: false,
    excludeArchived: false,
    customExcludePatterns: [],
    compareFileContents: false,
    viewMode: 'grid',
    customTargets: []
  };

  let localRepos: LocalRepo[] = [];
  let githubRepos: GitHubRepo[] = [];
  let matchedRepos: MatchedRepo[] = [];
  let availableBackups: ExistingBackup[] = [];
  let backupPrompt: { repo: MatchedRepo; backups: ExistingBackup[]; resolve: (choice: BackupChoice | null) => void } | null = null;
  let syncPreview: SyncPreview | null = null;
  let isSavingRepoPolicy = false;
  let editingRepo: MatchedRepo | null = null;
  let customTargets: CustomBackupTarget[] = [];
  let logs: string[] = [];

  let activeTab: LibraryView = 'all';
  let activeCategory = 'all';
  let workspace: HTMLElement;
  $: neededRepos = matchedRepos.filter(r => r.needsBackup).length;
  $: neededCustoms = customTargets.filter(t => t.enabled && t.needsBackup);
  $: needed = neededRepos + neededCustoms.length;
  $: hasBackupSources = config.scanPaths.some(path => path.trim()) || matchedRepos.length > 0 || customTargets.some(t => t.enabled);

  function navigate(view: LibraryView) {
    activeTab = view;
    activeCategory = 'all';
    searchQuery = '';
    workspace?.scrollTo({ top: 0 });
  }

  let searchQuery: string = '';
  let isScanningLocal: boolean = false;
  let isScanningGithub: boolean = false;
  let isCheckingBackup = false;
  let isCheckingStatus = false;
  $: isScanning = isScanningLocal || isCheckingStatus || isCheckingBackup;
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
  let disposed = false;
  let toastTimer: ReturnType<typeof setTimeout>;
  let matchRequest = 0;
  let githubMatchPending = false;
  let statusRequest = 0;
  let retryTargetStatus = false;
  $: if (retryTargetStatus && !isBackingUp) {
    retryTargetStatus = false;
    void checkCustomTargetsStatus();
  }
  let resultRevision = 0;
  const repoRevisions = new Map<string, number>();
  const targetRevisions = new Map<string, number>();
  const localRevisions = new Map<string, number>();
  let runDestination = '';
  const completedIds = new Set<string>();
  let unlistenProgress: UnlistenFn | null = null;
  let unlistenSyncPreview: UnlistenFn | null = null;

  function showToast(msg: string, type: 'success' | 'error' | 'info' = 'info') {
    toastMessage = msg;
    toastType = type;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toastMessage = null;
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
    [unlistenProgress, unlistenSyncPreview] = await Promise.all([
      listen<BackupProgressPayload>('backup-progress', (event) => {
      if (event.payload.completed) applyBackupResults([event.payload.completed]);
      if (event.payload.completed || event.payload.isFinished) syncPreview = null;
      backupProgress = event.payload;
      }),
      listen<SyncPreview>('sync-preview', (event) => { syncPreview = event.payload; })
    ]);

    if (disposed) { unlistenProgress(); unlistenSyncPreview(); return; }
    if (!await loadSettings()) return;
    await loadLocalCache();

    void checkCustomTargetsStatus();
    if (config.githubToken) void handleFetchGithub();
    if (await handleScanLocal(false)) await rematch(true);
  });

  onDestroy(() => {
    disposed = true;
    backupPrompt?.resolve(null);
    clearTimeout(toastTimer);
    if (unlistenProgress) {
      unlistenProgress();
    }
    unlistenSyncPreview?.();
    if (syncPreview) void invoke('answer_sync_preview', { requestId: syncPreview.requestId, approved: false }).catch(() => {});
  });

  async function loadSettings() {
    try {
      config = await invoke<AppConfig>('get_config');
      customTargets = config.customTargets || [];
      await checkDriveConnected();
      return true;
    } catch (e) {
      showToast(`設定の読み込みに失敗: ${e}`, 'error');
      return false;
    }
  }

  async function checkCustomTargetsStatus() {
    const request = ++statusRequest;
    if (isBackingUp) {
      retryTargetStatus = true;
      return false;
    }
    const since = resultRevision;
    try {
      const targets = await invoke<CustomBackupTarget[] | null>('check_custom_targets_status', {
        backupDest: config.backupDestination || ''
      });
      if (request !== statusRequest) return false;
      if (targets === null || isBackingUp) {
        // Restart after the backup releases its lock, including on failure or cancellation.
        retryTargetStatus = true;
        return false;
      }
      customTargets = keepCompleted(targets, customTargets, targetRevisions, since, t => t.id);
      config = { ...config, customTargets };
      return true;
    } catch (e) {
      console.error('カスタムターゲット変更確認エラー:', e);
      return false;
    }
  }

  async function loadLocalCache() {
    try {
      const cached = await invoke<LocalRepo[]>('get_local_cache');
      if (cached && cached.length > 0) {
        localRepos = cached;
        await rematch(false);
      }
    } catch (e) {
      console.error('キャッシュ読み込みエラー:', e);
    }
  }

  async function saveSettings(newConfig: AppConfig, retentionChange?: RetentionChange) {
    const mergedConfig: AppConfig = {
      ...newConfig,
      customTargets: customTargets.length > 0 ? customTargets : (config.customTargets || []),
      viewMode: config.viewMode || 'grid'
    };
    try {
      const pathsChanged = JSON.stringify(config.scanPaths) !== JSON.stringify(mergedConfig.scanPaths);
      const githubChanged = config.githubToken !== mergedConfig.githubToken ||
        config.excludeForks !== mergedConfig.excludeForks || config.excludeArchived !== mergedConfig.excludeArchived;
      config = await invoke<AppConfig>('save_app_config', { config: mergedConfig, retentionChange });
      showToast('設定を保存しました。', 'success');
      const updates = [checkDriveConnected(), checkCustomTargetsStatus()] as Promise<unknown>[];
      if (pathsChanged) updates.push(handleScanLocal(false));
      if (githubChanged && (config.githubToken || githubRepos.length)) updates.push(handleFetchGithub(false));
      void Promise.all(updates).then(() => rematch());
      return true;
    } catch (e) {
      showToast(`設定保存エラー: ${e}`, 'error');
      return false;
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

  async function handleScanLocal(refresh = true, announce = true) {
    if (isScanningLocal || isCheckingStatus) return false;
    isScanningLocal = true;
    const since = resultRevision;
    try {
      const scanned = await invoke<LocalRepo[]>('scan_local', { paths: config.scanPaths });
      localRepos = keepCompleted(scanned, localRepos, localRevisions, since, r => r.path);
      if (refresh) {
        isCheckingStatus = true;
        isScanningLocal = false;
        await Promise.all([checkDriveConnected(), rematch(true), checkCustomTargetsStatus()]);
      }
      const scanErrors = localRepos.filter(r => r.gitStatusSummary === 'ScanError').length;
      if (scanErrors) {
        showToast(`Git の状態を確認できないリポジトリが ${scanErrors} 件あります。一覧の「スキャン失敗」を確認してください。`, 'error');
      } else if (announce) {
        const offlineCount = localRepos.filter(r => r.gitStatusSummary === 'Offline').length;
        if (offlineCount > 0) {
          showToast(`${localRepos.length} 件を検出（非接続ドライブの ${offlineCount} 件のキャッシュを維持）。`, 'info');
        } else {
          showToast(`${localRepos.length} 件のローカルリポジトリを検出しました。`, 'info');
        }
      }
      return true;
    } catch (e) {
      showToast(`ローカル探査エラー: ${e}`, 'error');
      return false;
    } finally {
      isScanningLocal = false;
      isCheckingStatus = false;
      if (githubMatchPending && !isCheckingBackup) void rematch();
    }
  }

  async function handleFetchGithub(refresh = true) {
    if (isScanningGithub) return;
    isScanningGithub = true;
    try {
      githubRepos = await invoke<GitHubRepo[]>('fetch_github', {
        token: config.githubToken || null,
        excludeForks: config.excludeForks,
        excludeArchived: config.excludeArchived
      });
      if (refresh) {
        if (isCheckingStatus || isCheckingBackup) githubMatchPending = true;
        else await rematch();
      }
      showToast(`${githubRepos.length} 件の GitHub リポジトリを取得しました。`, 'success');
    } catch (e: any) {
      showToast(`GitHub取得失敗: ${e}`, 'error');
    } finally {
      isScanningGithub = false;
    }
  }

  async function rematch(checkLocalFiles = true) {
    githubMatchPending = false;
    const request = ++matchRequest;
    const since = resultRevision;
    try {
      const library = await invoke<RepositoryList>('match_repository_list', {
        githubRepos,
        localRepos,
        backupDest: config.backupDestination,
        customExcludes: config.customExcludePatterns,
        checkLocalFiles
      });
      if (request !== matchRequest) return false;
      matchedRepos = keepCompleted(library.repos, matchedRepos, repoRevisions, since, r => r.id);
      const used = new Set(matchedRepos.filter(r => r.localGitStatus !== 'Offline').map(r => r.backupFolder));
      availableBackups = library.availableBackups.filter(b => !used.has(b.folder));
      return true;
    } catch (e) {
      if (request === matchRequest) showToast(`リポジトリ照合エラー: ${e}`, 'error');
      return false;
    }
  }

  // A scan started before a completed copy may still be reading other targets.
  function keepCompleted<T>(incoming: T[], current: T[], revisions: Map<string, number>, since: number, key: (row: T) => string) {
    if (since === resultRevision) return incoming;
    const newer = new Map(current.filter(r => (revisions.get(key(r)) ?? 0) > since).map(r => [key(r), r]));
    return incoming.map(r => newer.get(key(r)) ?? r);
  }

  function applyBackupResults(results: BackupResult[]) {
    const repos = new Map<string, MatchedRepo>();
    const targets = new Map<string, CustomBackupTarget>();
    const locals = new Map<string, LocalRepo>();
    const used = new Set<string>();
    for (const { updatedRepo, updatedTarget, localRepo } of results) {
      if (runDestination !== config.backupDestination && !updatedTarget?.customDestination?.trim()) continue;
      const id = updatedRepo?.id ?? updatedTarget?.id;
      if (!id || completedIds.has(id)) continue;
      completedIds.add(id);
      const revision = ++resultRevision;
      if (updatedRepo) {
        repoRevisions.set(updatedRepo.id, revision);
        repos.set(updatedRepo.id, updatedRepo);
        if (updatedRepo.backupFolder) used.add(updatedRepo.backupFolder);
      }
      if (updatedTarget) {
        targetRevisions.set(updatedTarget.id, revision);
        targets.set(updatedTarget.id, updatedTarget);
      }
      if (localRepo) {
        localRevisions.set(localRepo.path, revision);
        locals.set(localRepo.path, localRepo);
      }
    }
    if (repos.size) matchedRepos = matchedRepos.map(r => repos.get(r.id) ?? r);
    if (used.size) availableBackups = availableBackups.filter(b => !used.has(b.folder));
    if (locals.size) localRepos = localRepos.map(r => locals.get(r.path) ?? r);
    if (targets.size) {
      customTargets = customTargets.map(t => targets.get(t.id) ?? t);
      config = { ...config, customTargets };
    }
    // The final response arrives after the destination lock has been released.
    if (results.some(result => result.overlapsInvalidated)) {
      void checkCustomTargetsStatus();
      void rematch();
    }
  }

  async function chooseBackups(repos: MatchedRepo[], manual = false) {
    const choices: Record<string, BackupChoice> = {};
    const claimed = new Set<string>();
    for (const repo of repos) {
      if (!repo.localPath || (repo.backupFolder && !manual)) continue;
      const backups = availableBackups.filter(b => !claimed.has(b.folder));
      if (manual && !backups.length) {
        showToast('引き継げるバックアップが見つかりませんでした。', 'info');
        return null;
      }
      if (!backups.length || (!manual && !backups.some(b => b.suggestedFor.includes(repo.id)))) continue;
      const choice = await new Promise<BackupChoice | null>(resolve => { backupPrompt = { repo, backups, resolve }; });
      if (!choice) return null;
      choices[repo.id] = choice;
      if (choice.kind === 'existing') claimed.add(choice.folder);
    }
    return choices;
  }

  function closeBackupPrompt(choice: BackupChoice | null) {
    backupPrompt?.resolve(choice);
    backupPrompt = null;
  }

  async function answerSyncPreview(approved: boolean) {
    if (!syncPreview) return;
    const { requestId } = syncPreview;
    syncPreview = null;
    try {
      await invoke('answer_sync_preview', { requestId, approved });
    } catch (e) {
      showToast(`同期の確認に失敗しました: ${e}`, 'error');
    }
  }

  async function saveRepoPolicy(syncDeletions: boolean) {
    const repo = editingRepo;
    if (!repo || isBackingUp || isSavingRepoPolicy) throw new Error('処理の完了後に再度お試しください。');
    isSavingRepoPolicy = true;
    try {
      await invoke('save_repo_backup_policy', { id: repo.id, syncDeletions });
      matchedRepos = matchedRepos.map(row => row.id === repo.id ? { ...row, syncDeletions } : row);
      await rematch();
    } finally {
      isSavingRepoPolicy = false;
    }
  }

  async function beginBackup(needsGlobal: boolean) {
    if (isBackingUp || isCheckingBackup || isSavingRepoPolicy) return false;
    if (needsGlobal && !config.backupDestination.trim()) {
      showToast('設定画面で共通バックアップ保存先を指定してください。', 'error');
      isSettingsOpen = true;
      return false;
    }
    isBackingUp = true;
    completedIds.clear();
    runDestination = config.backupDestination;
    if (needsGlobal && !await checkDriveConnected()) {
      isBackingUp = false;
      showToast(`保存先 (${config.backupDestination}) にアクセスできません。`, 'error');
      return false;
    }
    return true;
  }

  async function handleBackupSingle(repo: MatchedRepo, manual = false) {
    if (!await beginBackup(true)) return;
    const choices = await chooseBackups([repo], manual);
    if (!choices) { isBackingUp = false; return; }
    backupProgress = {
      currentRepo: repo.name,
      currentId: repo.id,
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
        choice: choices[repo.id],
        backupDest: runDestination,
        customExcludes: config.customExcludePatterns
      });

      applyBackupResults([res]);
      if (res.cancelled) {
        showToast(`${repo.name}: ${res.message}`, 'info');
      } else if (res.skipped) {
        showToast(`${repo.name} は既に最新です。${expirySummary(res.expiredRetirements)}`, 'info');
      } else if (res.success) {
        const message = repo.syncDeletions || res.retiredEntries ? `${repo.name}: ${res.message}` :
          `${repo.name} のバックアップが完了しました。${res.sourceFilesCopied > 0 ? `(${res.sourceFilesCopied}件更新)` : ''}`;
        showToast(message + expirySummary(res.expiredRetirements), 'success');
      } else {
        showToast(`${repo.name} バックアップ失敗: ${res.message}`, 'error');
      }
      if (!res.overlapsInvalidated && (!res.success || choices[repo.id]?.kind === 'existing')) void rematch();
    } catch (e) {
      showToast(`バックアップエラー: ${e}`, 'error');
      backupProgress = null;
      void rematch();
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
    ++statusRequest;
    const next = { ...config, customTargets: customTargets.filter(t => t.id !== target.id) };
    try {
      await invoke('save_app_config', { config: next });
      customTargets = customTargets.filter(t => t.id !== target.id);
      config = { ...config, customTargets };
      showToast(`「${target.name}」を削除しました。`, 'info');
    } catch (e) {
      showToast(`設定保存エラー: ${e}`, 'error');
    }
  }

  async function handleSaveCustomTarget(savedTarget: CustomBackupTarget) {
    ++statusRequest;
    const targets = customTargets.some(t => t.id === savedTarget.id)
      ? customTargets.map(t => t.id === savedTarget.id ? savedTarget : t)
      : [...customTargets, savedTarget];
    try {
      const saved = await invoke<AppConfig>('save_app_config', { config: { ...config, customTargets: targets } });
      const stored = saved.customTargets?.find(t => t.id === savedTarget.id) ?? savedTarget;
      customTargets = customTargets.some(t => t.id === stored.id)
        ? customTargets.map(t => t.id === stored.id ? stored : t)
        : [...customTargets, stored];
      config = { ...config, customTargets };
      showToast(`「${savedTarget.name}」を登録・保存しました。`, 'success');
      void checkCustomTargetsStatus();
      return true;
    } catch (e) {
      showToast(`設定保存エラー: ${e}`, 'error');
      return false;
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
    if (!await beginBackup(!hasCustom)) return;
    backupProgress = {
      currentRepo: target.name,
      currentId: target.id,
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
        backupDest: runDestination
      });
      applyBackupResults([res]);

      if (res.cancelled) {
        showToast(`${target.name}: ${res.message}`, 'info');
      } else if (res.skipped) {
        showToast(`${target.name}: 差分なし。${expirySummary(res.expiredRetirements)}`, 'info');
      } else if (res.success) {
        const message = target.syncDeletions || res.retiredEntries ? `${target.name}: ${res.message}` :
          `${target.name} の差分バックアップ完了！ (${res.sourceFilesCopied}件更新 / ${res.filesSkipped || 0}件スキップ)`;
        showToast(message + expirySummary(res.expiredRetirements), 'success');
      } else {
        showToast(`${target.name} バックアップ失敗: ${res.message}`, 'error');
      }
    } catch (e) {
      showToast(`バックアップエラー: ${e}`, 'error');
      backupProgress = null;
    } finally {
      isBackingUp = false;
    }
  }

  async function handleBackupAll() {
    if (isScanningLocal || isCheckingStatus || isCheckingBackup || isBackingUp || isSavingRepoPolicy) return;
    isCheckingBackup = true;
    try {
      const [scanned] = await Promise.all([
        handleScanLocal(false, false),
        checkDriveConnected()
      ]);
      if (!scanned || !await rematch(false)) return;
    } finally {
      isCheckingBackup = false;
      if (githubMatchPending) void rematch();
    }
    // Both worktrees and remote mirrors must be rechecked at execution time.
    const targetRepos = matchedRepos.filter(r => !r.localPath || r.localGitStatus !== 'Offline');
    const targetCustoms = customTargets.filter(t => t.enabled);
    const totalCount = targetRepos.length + targetCustoms.length;

    if (totalCount === 0) {
      if (matchedRepos.length > 0 && !isDriveConnected) {
        showToast(`保存先 (${config.backupDestination}) にアクセスできません。`, 'error');
        return;
      }
      showToast('バックアップが必要な対象はありません（全件最新）。', 'info');
      return;
    }

    await handleBackupSelectedUnified(targetRepos, targetCustoms);
  }

  async function handleBackupSelectedUnified(selectedRepos: MatchedRepo[], selectedCustoms: CustomBackupTarget[]) {
    const totalCount = selectedRepos.length + selectedCustoms.length;
    if (totalCount === 0) {
      showToast('バックアップ対象が選択されていません。', 'info');
      return;
    }

    const needsGlobal = selectedRepos.length > 0 || selectedCustoms.some(t => !t.customDestination || !t.customDestination.trim());
    if (!await beginBackup(needsGlobal)) return;
    const choices = await chooseBackups(selectedRepos);
    if (!choices) { isBackingUp = false; return; }
    backupProgress = {
      currentRepo: selectedRepos[0]?.name || selectedCustoms[0]?.name || '',
      currentId: selectedRepos[0]?.id || selectedCustoms[0]?.id || '',
      currentIndex: 1,
      totalRepos: totalCount,
      step: '選択差分保存の準備中...',
      isFinished: false,
      successCount: 0,
      failedCount: 0,
      skippedCount: 0
    };

    try {
      const results = await invoke<BackupResult[]>('backup_targets', {
        repos: selectedRepos, targets: selectedCustoms, choices,
        backupDest: runDestination, customExcludes: config.customExcludePatterns
      });
      applyBackupResults(results);
      const totalSkipped = results.filter(r => r.skipped).length;
      const totalCancelled = results.filter(r => r.cancelled).length;
      const totalFailed = results.filter(r => !r.success && !r.cancelled).length;
      const totalSuccess = results.length - totalSkipped - totalFailed - totalCancelled;
      const totalRetired = results.reduce((total, result) => total + (result.retiredEntries ?? 0), 0);
      const totalExpired = results.reduce((total, result) => total + (result.expiredRetirements ?? 0), 0);

      let msg = `選択 ${totalCount} 件中 ${totalSuccess} 件差分保存完了`;
      if (totalSkipped > 0) msg += ` (${totalSkipped} 件スキップ)`;
      if (totalFailed > 0) msg += ` [${totalFailed} 件失敗]`;
      if (totalCancelled > 0) msg += `（${totalCancelled} 件キャンセル）`;
      if (totalRetired > 0) msg += `（${totalRetired} 項目を退避）`;
      showToast(msg + expirySummary(totalExpired), totalFailed > 0 ? 'error' : 'success');
      if (selectedRepos.length && !results.some(r => r.overlapsInvalidated) && (totalFailed || Object.values(choices).some(c => c.kind === 'existing'))) void rematch();

    } catch (e) {
      showToast(`選択差分保存エラー: ${e}`, 'error');
      backupProgress = null;
      if (selectedRepos.length) void rematch();
      if (selectedCustoms.length) void checkCustomTargetsStatus();
    } finally {
      isBackingUp = false;
    }
  }

  function expirySummary(count = 0) {
    return count ? ` 期限切れの退避分を${count}件削除しました。` : '';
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

<div class="app-layout">
  <Sidebar active={activeTab} gitCount={matchedRepos.length} fileCount={customTargets.length}
    {needed} busy={isBackingUp || isScanningGithub} onNavigate={navigate} onFetch={() => handleFetchGithub()}
    onLogs={handleOpenLogs} onSettings={() => isSettingsOpen = true}/>
  <main class="workspace" bind:this={workspace}>
    <div class="workspace-inner">
    <Header active={activeTab} repoCount={matchedRepos.length} fileCount={customTargets.length} {needed} {hasBackupSources}
      bind:searchQuery backupDestination={config.backupDestination} {isScanning} {isCheckingStatus} {isCheckingBackup} {isBackingUp} {isDriveConnected}
      onScanLocal={() => handleScanLocal()} onBackupAll={handleBackupAll} onOpenSettings={() => isSettingsOpen = true}
      onOpenExplorer={handleOpenExplorer} onAddFolder={handleAddFolder} onAddFile={handleAddFile} onNavigate={navigate}/>

    {#if backupProgress}
      <BackupProgressBanner 
        progress={backupProgress} 
        onClose={() => backupProgress = null} 
      />
    {/if}

    <RepoList 
      {activeTab} bind:activeCategory bind:searchQuery
      repos={matchedRepos}
      {customTargets}
      userCategories={config.userCategories || []}
      viewMode={config.viewMode || 'grid'}
      onViewModeChange={handleViewModeChange}
      onBackupSingle={handleBackupSingle}
      onLinkBackup={(repo) => handleBackupSingle(repo, true)}
      onEditRepo={repo => editingRepo = repo}
      hasAvailableBackups={availableBackups.length > 0}
      onBackupSelected={(repos) => handleBackupSelectedUnified(repos, [])}
      onBackupCustomTarget={handleBackupSingleCustomTarget}
      onEditCustomTarget={handleEditCustomTarget}
      onDeleteCustomTarget={handleDeleteCustomTarget}
      onBackupSelectedUnified={handleBackupSelectedUnified}
      onOpenExplorer={handleOpenExplorer}
      onOpenBackupExplorer={handleOpenExplorer}
      {isBackingUp}
      {isDriveConnected}
      activeId={isBackingUp && backupProgress && !backupProgress.isFinished && !backupProgress.completed ? backupProgress.currentId : null}
      activeStep={isBackingUp && backupProgress && !backupProgress.isFinished ? backupProgress.step : null}
    />
    </div>
  </main>

  {#if toastMessage}
    <div class="toast {toastType} geek-panel">
      <span>{toastMessage}</span>
    </div>
  {/if}

  {#if editingRepo}
    <RepoSettingsDialog repo={editingRepo} saving={isSavingRepoPolicy} onClose={() => editingRepo = null} onSave={saveRepoPolicy} />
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

  {#if backupPrompt}
    {#key backupPrompt.repo.id}
      <BackupLinkDialog repo={backupPrompt.repo} backups={backupPrompt.backups} onChoose={closeBackupPrompt}/>
    {/key}
  {/if}

  {#if syncPreview}
    <SyncPreviewDialog preview={syncPreview} onChoose={answerSyncPreview}/>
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
</div>

<style>
  .app-layout {
    display: grid;
    grid-template-columns: 212px minmax(0, 1fr);
    height: 100dvh;
  }

  .workspace {
    min-width: 0;
    min-height: 0;
    overflow: auto;
    scrollbar-gutter: stable;
  }

  .workspace-inner {
    padding: 20px clamp(8px, 1vw, 16px) 38px;
  }

  @media (max-width: 960px) {
    .app-layout {
      grid-template-columns: 62px minmax(0, 1fr);
    }
  }

  @media (max-width: 580px) {
    .workspace-inner {
      padding: 12px 8px;
    }

    .app-layout {
      grid-template-columns: 51px minmax(0, 1fr);
    }
  }

  .toast {
    position: fixed;
    bottom: 20px;
    right: 20px;
    max-width: calc(100vw - 40px);
    overflow-wrap: anywhere;
    padding: 10px 16px;
    border-radius: var(--radius-sm);
    font-family: var(--font-sans);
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
