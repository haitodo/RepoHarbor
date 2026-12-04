<script lang="ts">
  import { modalFocus } from '#lib/modalFocus.ts';
  import { invoke } from '@tauri-apps/api/core';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { onMount, onDestroy } from 'svelte';
  import { 
    X, 
    Folder, 
    File, 
    FolderOpen, 
    Save, 
    Plus, 
    Tag, 
    HardDrive,
    Upload,
    AlertTriangle,
    Edit2,
    RotateCcw,
    Trash2,
    Check,
    Sparkles
  } from '@lucide/svelte';
  import type { CustomBackupTarget, FileInfo } from '#lib/types.ts';

  export let isOpen: boolean = false;
  export let target: CustomBackupTarget | null = null;
  export let defaultType: 'folder' | 'file' = 'folder';
  export let globalBackupDest: string = '';
  export let userCategories: string[] = ['ドキュメント', '設定・環境', 'プロジェクト', 'メディア', 'その他'];
  export let onUpdateCategories: ((cats: string[]) => void) | undefined = undefined;
  export let onClose: () => void;
  export let onSave: (target: CustomBackupTarget) => void;

  interface FileSourceItem {
    path: string;
    name: string; // 保存ファイル名（デフォルトは元のファイル名）
    size?: number;
    exists?: boolean;
    isDir?: boolean;
    isEditing?: boolean;
    tempEditName?: string;
  }

  let isDirectory: boolean = defaultType === 'folder';
  let name: string = '';
  let path: string = '';
  let fileSources: FileSourceItem[] = [];
  let category: string = 'ドキュメント';
  let newCategoryInput: string = '';
  let description: string = '';
  let enabled: boolean = true;
  let customExcludes: string[] = [];
  let newExcludeInput: string = '';
  let useCustomDestination: boolean = false;
  let customDestination: string = '';
  let syncDeletions = false;
  let lastOpen: boolean = false;
  let lastTargetId: string | null | undefined = undefined;
  let isDragOver: boolean = false;

  let disposed = false;
  let unlistenDragDrop: (() => void) | null = null;

  onMount(async () => {
    try {
      const appWindow = getCurrentWebviewWindow();
      unlistenDragDrop = await appWindow.onDragDropEvent((event) => {
        if (!isOpen) return;
        if (event.payload.type === 'enter' || event.payload.type === 'over') {
          isDragOver = true;
        } else if (event.payload.type === 'leave') {
          isDragOver = false;
        } else if (event.payload.type === 'drop') {
          isDragOver = false;
          const droppedPaths = event.payload.paths;
          if (droppedPaths && droppedPaths.length > 0) {
            handleIncomingPaths(droppedPaths);
          }
        }
      });
      if (disposed) unlistenDragDrop();
    } catch (e) {
      console.warn('Tauri onDragDropEvent listener could not be registered:', e);
    }
  });

  onDestroy(() => {
    disposed = true;
    if (unlistenDragDrop) {
      unlistenDragDrop();
      unlistenDragDrop = null;
    }
  });

  function normalizeCategory(cat: string): string {
    switch (cat) {
      case 'Documents': return 'ドキュメント';
      case 'Configs': return '設定・環境';
      case 'Projects': return 'プロジェクト';
      case 'Media': return 'メディア';
      case 'Other': return 'その他';
      default: return cat;
    }
  }

  $: categoriesList = Array.from(new Set([
    ...(userCategories && userCategories.length > 0 
        ? userCategories.map(normalizeCategory) 
        : ['ドキュメント', '設定・環境', 'プロジェクト', 'メディア', 'その他']),
    ...(target?.category ? [normalizeCategory(target.category)] : [])
  ]));

  async function initForm() {
    if (target) {
      isDirectory = target.isDirectory;
      name = target.name;
      path = target.path;

      const rawPaths = target.sourcePaths && target.sourcePaths.length > 0
        ? target.sourcePaths
        : (!target.isDirectory && target.path ? [target.path] : []);

      fileSources = rawPaths.map((sourcePath, index) => {
        const fallback = extractBasename(sourcePath);
        const savedName = target.sourceNames?.[index] || fallback;
        return {
          path: sourcePath,
          name: savedName,
          isEditing: false,
          tempEditName: savedName
        };
      });

      category = normalizeCategory(target.category);
      description = target.description || '';
      enabled = target.enabled;
      customExcludes = [...(target.customExcludes || [])];
      useCustomDestination = !!(target.customDestination && target.customDestination.trim());
      customDestination = target.customDestination || '';
      syncDeletions = !!target.syncDeletions;
    } else {
      isDirectory = defaultType === 'folder';
      name = '';
      path = '';
      fileSources = [];
      category = categoriesList[0] || 'ドキュメント';
      description = '';
      enabled = true;
      customExcludes = isDirectory ? ['*.tmp', '.cache/**', 'node_modules/**'] : [];
      useCustomDestination = false;
      customDestination = '';
      syncDeletions = false;
    }
    newCategoryInput = '';
    isDragOver = false;

    if (!isDirectory && fileSources.length > 0) {
      await refreshFileMetadata();
    }
  }

  $: if (isOpen && (!lastOpen || target?.id !== lastTargetId)) {
    lastOpen = true;
    lastTargetId = target?.id;
    initForm();
  } else if (!isOpen) {
    lastOpen = false;
    lastTargetId = undefined;
  }

  async function refreshFileMetadata() {
    const pathsToQuery = fileSources.map(s => s.path);
    if (pathsToQuery.length === 0) return;
    try {
      const infos = await invoke<FileInfo[]>('get_files_info', { paths: pathsToQuery });
      const infoMap = new Map<string, FileInfo>();
      for (const info of infos) {
        infoMap.set(info.path.toLowerCase(), info);
      }
      fileSources = fileSources.map(source => {
        const found = infoMap.get(source.path.toLowerCase());
        if (found) {
          return {
            ...source,
            size: found.size,
            exists: found.exists,
            isDir: found.isDir
          };
        }
        return source;
      });
    } catch (e) {
      console.warn('ファイル情報取得失敗:', e);
    }
  }

  function addNewCategory() {
    const trimmed = newCategoryInput.trim();
    if (!trimmed) return;
    if (!categoriesList.includes(trimmed)) {
      const updated = [...categoriesList, trimmed];
      if (onUpdateCategories) {
        onUpdateCategories(updated);
      }
    }
    category = trimmed;
    newCategoryInput = '';
  }

  function removeCategory(catToRemove: string, e: Event) {
    e.stopPropagation();
    if (categoriesList.length <= 1) return;
    const updated = categoriesList.filter(c => c !== catToRemove);
    if (category === catToRemove) {
      category = updated[0] || 'その他';
    }
    if (onUpdateCategories) {
      onUpdateCategories(updated);
    }
  }

  function extractBasename(fullPath: string): string {
    const clean = fullPath.replace(/\\/g, '/').replace(/\/$/, '');
    const parts = clean.split('/');
    return parts[parts.length - 1] || '';
  }

  function getParentDir(fullPath: string): string {
    const clean = fullPath.replace(/\\/g, '/');
    const idx = clean.lastIndexOf('/');
    if (idx <= 0) return '';
    const parent = clean.slice(0, idx);
    if (parent.length > 34) {
      return '...' + parent.slice(parent.length - 30) + '/';
    }
    return parent + '/';
  }

  function getFileExtension(filename: string): string {
    const clean = filename.trim();
    const idx = clean.lastIndexOf('.');
    if (idx <= 0) return 'FILE';
    return clean.slice(idx + 1).toUpperCase().slice(0, 5);
  }

  function getExtensionBadgeClass(ext: string): string {
    switch (ext) {
      case 'JSON':
      case 'YAML':
      case 'YML':
      case 'TOML':
      case 'ENV':
      case 'INI':
      case 'CONF':
      case 'XML':
        return 'badge-config';
      case 'MD':
      case 'TXT':
      case 'PDF':
      case 'DOC':
      case 'DOCX':
        return 'badge-doc';
      case 'PNG':
      case 'JPG':
      case 'JPEG':
      case 'SVG':
      case 'GIF':
      case 'WEBP':
        return 'badge-media';
      case 'JS':
      case 'TS':
      case 'RS':
      case 'PY':
      case 'GO':
      case 'HTML':
      case 'CSS':
      case 'SH':
      case 'BAT':
      case 'PS1':
        return 'badge-code';
      default:
        return 'badge-file';
    }
  }

  function formatBytes(bytes: number | undefined): string {
    if (bytes === undefined || bytes === null || bytes === 0) return '0 B';
    const k = 1024;
    const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
    const i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(1)) + ' ' + sizes[i];
  }

  $: totalFileBytes = fileSources.reduce((acc, cur) => acc + (cur.size || 0), 0);

  $: effectiveCategory = category ? normalizeCategory(category) : 'ドキュメント';
  $: targetBaseName = name.trim() || (path ? extractBasename(path) : '未設定');

  $: resolvedPreviewPath = (() => {
    const folderName = name.trim() || (isDirectory ? (path ? extractBasename(path) : '未設定') : 'ファイル保存先');
    if (useCustomDestination) {
      if (!customDestination.trim()) {
        return '(個別保存先フォルダを指定してください)';
      }
      const cleanDest = customDestination.trim().replace(/[\\/]+$/, '');
      if (isDirectory) {
        return `${cleanDest}\\${folderName}\\...`;
      } else {
        if (fileSources.length === 1) {
          return `${cleanDest}\\${folderName}\\${fileSources[0].name}`;
        } else if (fileSources.length > 1) {
          return `${cleanDest}\\${folderName}\\ (${fileSources.length}件のファイル)`;
        } else {
          return `${cleanDest}\\${folderName}\\...`;
        }
      }
    } else {
      const cleanGlobal = (globalBackupDest || '').trim().replace(/[\\/]+$/, '');
      const prefix = cleanGlobal || '<共通保存先未設定>';
      if (isDirectory) {
        return `${prefix}\\Files\\${effectiveCategory}\\${folderName}\\...`;
      } else {
        if (fileSources.length === 1) {
          return `${prefix}\\Files\\${effectiveCategory}\\${folderName}\\${fileSources[0].name}`;
        } else if (fileSources.length > 1) {
          return `${prefix}\\Files\\${effectiveCategory}\\${folderName}\\ (${fileSources.length}件のファイル)`;
        } else {
          return `${prefix}\\Files\\${effectiveCategory}\\${folderName}\\...`;
        }
      }
    }
  })();

  function syncPrimaryPath() {
    path = fileSources[0]?.path || '';
  }

  async function handleIncomingPaths(paths: string[]) {
    if (isDirectory) {
      path = paths[0];
      if (!name.trim()) {
        name = extractBasename(paths[0]);
      }
    } else {
      await appendFilePaths(paths);
    }
  }

  async function appendFilePaths(paths: string[]) {
    const existing = new Set(fileSources.map(s => s.path.toLowerCase()));
    const newPaths = paths.filter(p => !existing.has(p.toLowerCase()));
    if (newPaths.length === 0) return;

    let infos: FileInfo[] = [];
    try {
      infos = await invoke<FileInfo[]>('get_files_info', { paths: newPaths });
    } catch (e) {
      console.warn('ファイル情報取得失敗:', e);
    }

    const infoMap = new Map<string, FileInfo>();
    for (const info of infos) {
      infoMap.set(info.path.toLowerCase(), info);
    }

    const additions: FileSourceItem[] = newPaths.map(p => {
      const found = infoMap.get(p.toLowerCase());
      const base = extractBasename(p);
      return {
        path: p,
        name: base,
        size: found ? found.size : undefined,
        exists: found ? found.exists : true,
        isDir: found ? found.isDir : false,
        isEditing: false,
        tempEditName: base
      };
    });

    fileSources = [...fileSources, ...additions];
    syncPrimaryPath();

    if (!name.trim() || name === 'まとめたファイル' || name === '新規バックアップ') {
      if (fileSources.length === 1) {
        name = fileSources[0].name;
      } else {
        name = '設定・ファイルまとめ';
      }
    }
  }

  async function browseFiles() {
    try {
      const selected = await invoke<string[]>('select_files', { defaultPath: path || null });
      if (selected && selected.length > 0) {
        await appendFilePaths(selected);
      }
    } catch (e) {
      console.error('ファイル選択エラー:', e);
    }
  }

  function removeFileSource(index: number) {
    fileSources = fileSources.filter((_, i) => i !== index);
    syncPrimaryPath();
  }

  async function browseFolder() {
    try {
      const selected = await invoke<string | null>('select_folder', { defaultPath: path || null });
      if (selected) {
        path = selected;
        if (!name.trim()) {
          name = extractBasename(selected);
        }
      }
    } catch (e) {
      console.error('フォルダ選択エラー:', e);
    }
  }

  async function browseCustomDestination() {
    try {
      const selected = await invoke<string | null>('select_folder', {
        defaultPath: customDestination || globalBackupDest || null
      });
      if (selected) {
        customDestination = selected;
      }
    } catch (e) {
      console.error('保存先フォルダ選択エラー:', e);
    }
  }

  // 重複ファイル名の検知
  $: duplicateNameSet = (() => {
    const counts = new Map<string, number>();
    for (const s of fileSources) {
      const trimmedLower = s.name.trim().toLowerCase();
      if (trimmedLower) {
        counts.set(trimmedLower, (counts.get(trimmedLower) || 0) + 1);
      }
    }
    return new Set([...counts.entries()].filter(([_, c]) => c > 1).map(([n]) => n));
  })();

  $: hasDuplicates = duplicateNameSet.size > 0;

  // 重複ファイル名に自動連番を付与して衝突を解消
  function autoResolveDuplicates() {
    const taken = new Set(fileSources.map(s => s.name.trim().toLowerCase()));
    const next = new Map<string, number>();
    fileSources = fileSources.map(source => {
      const name = source.name.trim();
      const key = name.toLowerCase();
      if (!next.has(key)) {
        next.set(key, 2);
        return source;
      }
      const dot = name.lastIndexOf('.');
      const stem = dot > 0 ? name.slice(0, dot) : name;
      const ext = dot > 0 ? name.slice(dot) : '';
      let number = next.get(key)!;
      let candidate: string;
      do {
        candidate = `${stem}_${number++}${ext}`;
      } while (taken.has(candidate.toLowerCase()));
      next.set(key, number);
      taken.add(candidate.toLowerCase());
      return { ...source, name: candidate, tempEditName: candidate, isEditing: false };
    });
  }

  function startEditName(index: number) {
    fileSources[index].isEditing = true;
    fileSources[index].tempEditName = fileSources[index].name;
    fileSources = [...fileSources];
  }

  function saveEditName(index: number) {
    const trimmed = (fileSources[index].tempEditName || '').trim();
    if (!trimmed) {
      alert('保存ファイル名を入力してください。');
      return;
    }
    if (/[\\/]/.test(trimmed)) {
      alert('ファイル名にスラッシュやバックスラッシュは使用できません。');
      return;
    }
    fileSources[index].name = trimmed;
    fileSources[index].isEditing = false;
    fileSources = [...fileSources];
  }

  function cancelEditName(index: number) {
    fileSources[index].isEditing = false;
    fileSources[index].tempEditName = fileSources[index].name;
    fileSources = [...fileSources];
  }

  function resetToOriginalName(index: number) {
    const orig = extractBasename(fileSources[index].path);
    fileSources[index].name = orig;
    fileSources[index].tempEditName = orig;
    fileSources[index].isEditing = false;
    fileSources = [...fileSources];
  }

  function addExclude() {
    const trimmed = newExcludeInput.trim();
    if (trimmed && !customExcludes.includes(trimmed)) {
      customExcludes = [...customExcludes, trimmed];
      newExcludeInput = '';
    }
  }

  function removeExclude(index: number) {
    customExcludes = customExcludes.filter((_, i) => i !== index);
  }

  function handleSave() {
    if (!name.trim()) {
      alert('バックアップ名を入力してください。');
      return;
    }
    if (/[\\/]/.test(name.trim())) {
      alert('バックアップ名にフォルダ区切り文字 (\\ や /) は使用できません。');
      return;
    }

    if (isDirectory) {
      if (!path.trim()) {
        alert('対象フォルダのパスを指定してください。');
        return;
      }
    } else {
      if (fileSources.length === 0) {
        alert('バックアップするファイルを1件以上追加してください。');
        return;
      }
      const names = fileSources.map(s => s.name.trim());
      if (names.some(n => !n || /[\\/]/.test(n))) {
        alert('各ファイルの保存名が不正です。フォルダ区切り文字は使用できません。');
        return;
      }
      if (new Set(names.map(n => n.toLowerCase())).size !== names.length) {
        alert('保存ファイル名が重複しています。「連番で自動解消」を実行するか、重複しているファイル名を変更してください。');
        return;
      }
    }

    const finalCategory = category ? normalizeCategory(category) : 'ドキュメント';

    const updatedTarget: CustomBackupTarget = {
      id: target?.id || `target-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      name: name.trim(),
      path: isDirectory ? path.trim() : (fileSources[0]?.path || ''),
      isDirectory,
      category: finalCategory,
      description: description.trim() || undefined,
      enabled,
      customExcludes,
      lastBackup: target?.lastBackup,
      lastStatus: target?.lastStatus,
      lastCopiedFiles: target?.lastCopiedFiles || 0,
      lastTotalFiles: isDirectory ? (target?.lastTotalFiles || 0) : fileSources.length,
      lastBytesCopied: target?.lastBytesCopied || 0,
      needsBackup: target ? target.needsBackup : true,
      backupPath: target?.backupPath,
      syncDeletions: isDirectory && syncDeletions,
      customDestination: useCustomDestination && customDestination.trim() ? customDestination.trim() : null,
      sourcePaths: !isDirectory ? fileSources.map(s => s.path) : undefined,
      sourceNames: !isDirectory ? fileSources.map(s => s.name.trim()) : undefined,
      destinationFolder: !isDirectory ? name.trim() : undefined,
    };

    onSave(updatedTarget);
    onClose();
  }
</script>

{#if isOpen}
  <div class="modal-overlay" use:modalFocus aria-label="バックアップ対象の編集・登録" role="dialog" aria-modal="true" tabindex="-1" on:click|self={onClose} on:keydown={(e) => e.key === 'Escape' && onClose()}>
    <div class="modal-card geek-panel">
      <!-- ヘッダー -->
      <div class="modal-header">
        <div class="header-title">
          {#if isDirectory}
            <Folder size={16} class="accent-icon" />
          {:else}
            <File size={16} class="accent-icon" />
          {/if}
          <h2>{target ? 'バックアップ対象の編集' : (isDirectory ? '新規フォルダバックアップの登録' : '新規ファイルバックアップの登録')}</h2>
        </div>
        <button class="btn-icon" on:click={onClose} title="閉じる">
          <X size={16} />
        </button>
      </div>

      <div class="modal-body">
        <!-- 1. バックアップ種別 -->
        <div class="section">
          <span class="field-label">バックアップ種別</span>
          <div class="type-selector">
            <button 
              type="button" 
              class="type-btn" 
              class:active={isDirectory} 
              on:click={() => { isDirectory = true; if (!target && customExcludes.length === 0) customExcludes = ['*.tmp', '.cache/**']; }}
            >
              <Folder size={14} />
              <span>フォルダ（一括差分同期）</span>
            </button>
            <button 
              type="button" 
              class="type-btn" 
              class:active={!isDirectory} 
              on:click={() => { isDirectory = false; }}
            >
              <File size={14} />
              <span>ファイル（差分保存）</span>
            </button>
          </div>
        </div>

        <!-- 2. 対象指定 (フォルダ or ファイル一覧) -->
        {#if isDirectory}
          <div class="section">
            <label class="field-label" for="target-path">対象フォルダのパス <span class="required">*</span></label>
            <div class="input-add-group">
              <input 
                id="target-path"
                type="text" 
                class="input-full" 
                placeholder="例: D:\Documents\Work または C:\Projects\MyProject" 
                bind:value={path}
                on:blur={() => { if (!name.trim() && path.trim()) name = extractBasename(path); }}
              />
              <button type="button" class="btn btn-secondary" on:click={browseFolder} title="ダイアログでフォルダを参照">
                <FolderOpen size={13} /> 参照...
              </button>
            </div>
          </div>
        {:else}
          <!-- ファイルモード -->
          <div class="section file-section">
            <div class="file-section-header">
              <span class="field-label">バックアップするファイル <span class="required">*</span></span>
              {#if fileSources.length > 0}
                <div class="file-summary-tag">
                  <span class="count-badge">{fileSources.length} 件</span>
                  {#if totalFileBytes > 0}
                    <span class="size-badge">({formatBytes(totalFileBytes)})</span>
                  {/if}
                </div>
              {/if}
            </div>

            <!-- ドロップゾーン -->
            <div 
              class="drop-zone"
              class:drag-over={isDragOver}
              class:compact={fileSources.length > 0}
              role="region"
              aria-label="ファイルドロップエリア"
              on:dragover|preventDefault={() => isDragOver = true}
              on:dragleave={() => isDragOver = false}
              on:drop|preventDefault={(e) => {
                isDragOver = false;
                if (e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files.length > 0) {
                  const paths = [];
                  for (let i = 0; i < e.dataTransfer.files.length; i++) {
                    const f = e.dataTransfer.files[i] as any;
                    if (f.path) paths.push(f.path);
                  }
                  if (paths.length > 0) appendFilePaths(paths);
                }
              }}
            >
              <div class="drop-zone-content">
                <div class="drop-icon-box">
                  <Upload size={fileSources.length > 0 ? 14 : 20} class="drop-icon" />
                </div>
                <div class="drop-text-box">
                  {#if fileSources.length === 0}
                    <span class="drop-main-text">ファイルをここにドラッグ＆ドロップ</span>
                    <span class="drop-sub-text">または下のボタンから選択（複数選択可）</span>
                  {:else}
                    <span class="drop-compact-text">さらにファイルを追加する場合はドラッグ＆ドロップ</span>
                  {/if}
                </div>
                <button type="button" class="btn btn-primary btn-sm btn-browse-files" on:click={browseFiles}>
                  <Plus size={13} /> {fileSources.length > 0 ? 'さらに追加' : 'ファイルを選択'}
                </button>
              </div>
            </div>

            <!-- 重複警告アラート -->
            {#if hasDuplicates}
              <div class="duplicate-alert">
                <div class="alert-content">
                  <AlertTriangle size={15} class="alert-icon" />
                  <div class="alert-texts">
                    <span class="alert-title">同名のファイルが存在します</span>
                    <span class="alert-desc">保存先フォルダで名前が重複すると上書きされてしまいます。</span>
                  </div>
                </div>
                <button type="button" class="btn btn-warning-subtle btn-xs" on:click={autoResolveDuplicates} title="重複しているファイル名に自動で連番 (_2, _3) を付与します">
                  <Sparkles size={11} /> 連番で自動解消
                </button>
              </div>
            {/if}

            <!-- ファイル一覧リスト -->
            {#if fileSources.length > 0}
              <div class="files-container">
                <div class="files-toolbar">
                  <span class="toolbar-title">登録ファイル一覧 ({fileSources.length}件)</span>
                  <div class="toolbar-actions">
                    <button type="button" class="btn-text-danger" on:click={() => { fileSources = []; syncPrimaryPath(); }} title="追加したファイルをすべてクリア">
                      <Trash2 size={11} /> すべてクリア
                    </button>
                  </div>
                </div>

                <div class="file-items-list">
                  {#each fileSources as source, index}
                    {@const ext = getFileExtension(source.name)}
                    {@const isDuplicate = duplicateNameSet.has(source.name.trim().toLowerCase())}
                    {@const isRenamed = source.name.trim() !== extractBasename(source.path)}

                    <div class="file-item-card" class:has-collision={isDuplicate}>
                      <!-- 拡張子バッジ -->
                      <div class="file-ext-badge {getExtensionBadgeClass(ext)}">
                        {ext}
                      </div>

                      <!-- ファイルメイン情報 -->
                      <div class="file-info-main">
                        {#if source.isEditing}
                          <!-- インラインリネーム編集モード -->
                          <div class="inline-rename-row">
                            <input 
                              type="text" 
                              class="input-inline-rename" 
                              bind:value={source.tempEditName} 
                              placeholder="保存ファイル名"
                              on:keydown={(e) => {
                                if (e.key === 'Enter') saveEditName(index);
                                if (e.key === 'Escape') cancelEditName(index);
                              }}
                            />
                            <button type="button" class="btn-icon-action confirm" on:click={() => saveEditName(index)} title="変更を適用">
                              <Check size={12} />
                            </button>
                            <button type="button" class="btn-icon-action cancel" on:click={() => cancelEditName(index)} title="キャンセル">
                              <X size={12} />
                            </button>
                          </div>
                        {:else}
                          <!-- 通常表示モード（保存名ではなく本来のファイル名をすっきり表示） -->
                          <div class="file-name-line">
                            <span class="file-name-text" title={source.name}>{source.name}</span>
                            
                            {#if isRenamed}
                              <span class="renamed-tag" title={`元のファイル名: ${extractBasename(source.path)}`}>
                                別名保存
                              </span>
                            {/if}

                            {#if isDuplicate}
                              <span class="duplicate-tag" title="保存先で衝突します。リネームするか「自動解消」を実行してください">
                                衝突
                              </span>
                            {/if}
                          </div>
                        {/if}

                        <!-- パスとサイズメタ情報 -->
                        <div class="file-meta-line" title={source.path}>
                          <span class="file-parent-dir">{getParentDir(source.path)}</span>
                          {#if source.exists === false}
                            <span class="missing-warning">⚠️ ファイルが見つかりません</span>
                          {:else if source.size !== undefined}
                            <span class="file-size">{formatBytes(source.size)}</span>
                          {/if}
                        </div>
                      </div>

                      <!-- アクションボタン群 -->
                      <div class="file-actions">
                        {#if !source.isEditing}
                          {#if isRenamed}
                            <button type="button" class="btn-icon-action reset" on:click={() => resetToOriginalName(index)} title="元のファイル名に戻す">
                              <RotateCcw size={11} />
                            </button>
                          {/if}
                          <button type="button" class="btn-icon-action edit" on:click={() => startEditName(index)} title="保存ファイル名を別名に変更（リネーム）">
                            <Edit2 size={11} />
                          </button>
                        {/if}
                        <button type="button" class="btn-icon-action delete" on:click={() => removeFileSource(index)} title="このファイルをリストから除外">
                          <X size={12} />
                        </button>
                      </div>
                    </div>
                  {/each}
                </div>
              </div>
            {/if}
          </div>
        {/if}

        <!-- 3. バックアップ名 (表示名 / グループ名) -->
        <div class="section">
          <label class="field-label" for="target-name">
            {isDirectory ? 'バックアップ名 (表示名)' : 'バックアップセット名 (グループ名)'} <span class="required">*</span>
          </label>
          <p class="section-desc">
            {isDirectory ? 'ダッシュボード上で識別するための名前です。' : 'ダッシュボードでの表示名、および保存先でファイルをまとめるフォルダ名です。'}
          </p>
          <input 
            id="target-name"
            type="text" 
            class="input-full" 
            placeholder={isDirectory ? "例: 業務ドキュメント" : "例: 本番環境設定ファイルまとめ"} 
            bind:value={name}
          />
        </div>

        <!-- 4. カテゴリ分類 -->
        <div class="section">
          <span class="field-label">カテゴリ分類</span>
          <div class="category-pills">
            {#each categoriesList as cat}
              <button 
                type="button" 
                class="cat-pill" 
                class:active={normalizeCategory(category) === cat} 
                on:click={() => { category = cat; }}
              >
                <Tag size={11} />
                <span>{cat}</span>
                {#if categoriesList.length > 1}
                  <span 
                    class="btn-cat-remove" 
                    role="button"
                    tabindex="0"
                    on:click={(e) => removeCategory(cat, e)}
                    on:keydown={(e) => (e.key === 'Enter' || e.key === ' ') && removeCategory(cat, e)}
                    title={`「${cat}」カテゴリを候補から削除`}
                  >
                    <X size={10} />
                  </span>
                {/if}
              </button>
            {/each}
          </div>
          <div class="custom-cat-row">
            <input 
              type="text" 
              placeholder="新しいカテゴリ名を入力 (例: 業務資料, ゲームセーブ)" 
              bind:value={newCategoryInput}
              on:keydown={(e) => e.key === 'Enter' && addNewCategory()}
              class="input-sub"
            />
            <button 
              type="button" 
              class="btn btn-secondary btn-xs" 
              on:click={addNewCategory} 
              disabled={!newCategoryInput.trim()}
              title="新しいカテゴリを一覧に追加"
            >
              <Plus size={11} /> 追加
            </button>
          </div>
        </div>

        {#if isDirectory}
          <div class="section">
            <label class="field-label" for="target-backup-mode">バックアップ方式</label>
            <select id="target-backup-mode" class="input-full" bind:value={syncDeletions}>
              <option value={false}>削除を反映しない</option>
              <option value={true}>削除を反映する</option>
            </select>
            {#if syncDeletions}
              <p class="section-desc">初回の同期で、保存先から退避する項目を確認します。</p>
            {/if}
          </div>
        {/if}

        <!-- 5. 保存先ストレージ / ディレクトリ設定 -->
        <div class="section">
          <span class="field-label">保存先ストレージ / ディレクトリ</span>
          <div class="destination-mode-selector">
            <button 
              type="button" 
              class="dest-mode-btn" 
              class:active={!useCustomDestination} 
              on:click={() => useCustomDestination = false}
            >
              <HardDrive size={13} />
              <span>全体共通の保存先を使用</span>
            </button>
            <button 
              type="button" 
              class="dest-mode-btn" 
              class:active={useCustomDestination} 
              on:click={() => useCustomDestination = true}
            >
              <FolderOpen size={13} />
              <span>個別保存先フォルダを指定</span>
            </button>
          </div>

          {#if useCustomDestination}
            <div class="input-add-group custom-dest-input-row">
              <input 
                type="text" 
                class="input-full" 
                placeholder="例: D:\WorkBackup または Z:\NAS\Archive" 
                bind:value={customDestination}
              />
              <button type="button" class="btn btn-secondary" on:click={browseCustomDestination} title="保存先フォルダを参照">
                <FolderOpen size={13} /> 参照...
              </button>
            </div>
          {/if}

          <!-- 実際の保存先プレビュー -->
          <div class="dest-preview-box">
            <span class="preview-label">実際のバックアップ先パス:</span>
            <span class="preview-path" title={resolvedPreviewPath}>
              {resolvedPreviewPath}
            </span>
          </div>
        </div>

        <!-- 6. 説明・メモ -->
        <div class="section">
          <label class="field-label" for="target-desc">説明・メモ (任意)</label>
          <input 
            id="target-desc"
            type="text" 
            class="input-full" 
            placeholder="バックアップの用途や注意点など" 
            bind:value={description}
          />
        </div>

        <!-- 7. フォルダ時の除外パターン -->
        {#if isDirectory}
          <div class="section">
            <span class="field-label">このフォルダ専用の除外パターン (GLOB)</span>
            <p class="section-desc">バックアップから除外するパターン（グローバル設定の除外も併せて適用されます）。</p>
            <div class="patterns-grid">
              {#each customExcludes as pat, idx}
                <div class="pattern-chip">
                  <span>{pat}</span>
                  <button type="button" class="btn-chip-remove" on:click={() => removeExclude(idx)}>
                    <X size={11} />
                  </button>
                </div>
              {/each}
            </div>
            <div class="input-add-group">
              <input 
                type="text" 
                placeholder="例: *.cache, build/**, node_modules/**" 
                bind:value={newExcludeInput}
                on:keydown={(e) => e.key === 'Enter' && addExclude()}
              />
              <button type="button" class="btn btn-secondary" on:click={addExclude}>
                <Plus size={13} /> 追加
              </button>
            </div>
          </div>
        {/if}

        <!-- 8. 有効フラグ -->
        <div class="section checkbox-section">
          <label class="checkbox-label">
            <input type="checkbox" bind:checked={enabled} />
            <span>一括バックアップ対象として有効にする</span>
          </label>
        </div>
      </div>

      <!-- モーダルフッター -->
      <div class="modal-footer">
        <button type="button" class="btn btn-secondary" on:click={onClose}>キャンセル</button>
        <button type="button" class="btn btn-primary" on:click={handleSave}>
          <Save size={13} /> {target ? '変更を保存' : '登録する'}
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .modal-card {
    width: 100%;
    max-width: 620px;
    max-height: 88vh;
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

  .modal-body {
    padding: 20px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 14px;
    background: var(--bg-surface);
  }

  .file-section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .file-section-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .file-summary-tag {
    display: flex;
    align-items: center;
    gap: 5px;
  }

  .count-badge {
    background: rgba(56, 189, 248, 0.15);
    color: var(--accent-cyan);
    font-family: var(--font-mono);
    font-size: 0.72rem;
    padding: 1px 6px;
    border-radius: var(--radius-sm);
    border: 1px solid rgba(56, 189, 248, 0.25);
  }

  .size-badge {
    color: var(--text-muted);
    font-family: var(--font-mono);
    font-size: 0.7rem;
  }

  /* ドロップゾーン */
  .drop-zone {
    border: 1px dashed rgba(56, 189, 248, 0.35);
    border-radius: var(--radius-sm);
    background: rgba(15, 23, 42, 0.35);
    padding: 16px 14px;
    transition: all 0.15s ease;
  }

  .drop-zone.compact {
    padding: 8px 12px;
    background: rgba(15, 23, 42, 0.2);
  }

  .drop-zone.drag-over {
    border-color: var(--accent-cyan);
    background: rgba(56, 189, 248, 0.12);
    box-shadow: 0 0 12px rgba(56, 189, 248, 0.2);
  }

  .drop-zone-content {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }

  .drop-icon-box {
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--accent-cyan);
  }

  .drop-text-box {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .drop-main-text {
    font-size: 0.8rem;
    font-weight: 500;
    color: var(--text-main);
  }

  .drop-sub-text {
    font-size: 0.68rem;
    color: var(--text-muted);
  }

  .drop-compact-text {
    font-size: 0.72rem;
    color: var(--text-dim);
  }

  .btn-browse-files {
    flex-shrink: 0;
  }

  /* 重複アラート */
  .duplicate-alert {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 7px 10px;
    border-radius: var(--radius-sm);
    background: rgba(245, 158, 11, 0.12);
    border: 1px solid rgba(245, 158, 11, 0.35);
  }

  .alert-content {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  :global(.alert-icon) {
    color: #fbbf24;
    flex-shrink: 0;
  }

  .alert-texts {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  .alert-title {
    font-size: 0.72rem;
    font-weight: 600;
    color: #fbbf24;
  }

  .alert-desc {
    font-size: 0.66rem;
    color: var(--text-dim);
  }

  .btn-warning-subtle {
    background: rgba(245, 158, 11, 0.2);
    border: 1px solid rgba(245, 158, 11, 0.4);
    color: #fbbf24;
    cursor: pointer;
    border-radius: var(--radius-sm);
    padding: 3px 8px;
    font-size: 0.7rem;
    display: flex;
    align-items: center;
    gap: 4px;
    transition: all 0.1s ease;
    white-space: nowrap;
  }

  .btn-warning-subtle:hover {
    background: rgba(245, 158, 11, 0.35);
    color: #fff;
  }

  /* ファイル一覧コンテナ */
  .files-container {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border: 1px solid var(--border-color);
    border-radius: var(--radius-sm);
    background: rgba(15, 23, 42, 0.25);
    padding: 8px;
  }

  .files-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 4px 4px 4px;
    border-bottom: 1px solid rgba(255, 255, 255, 0.05);
  }

  .toolbar-title {
    font-family: var(--font-mono);
    font-size: 0.7rem;
    color: var(--text-dim);
    font-weight: 600;
  }

  .btn-text-danger {
    background: transparent;
    border: none;
    color: var(--text-dim);
    font-size: 0.68rem;
    cursor: pointer;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 2px 5px;
    border-radius: 2px;
    transition: all 0.1s ease;
  }

  .btn-text-danger:hover {
    color: #ef4444;
    background: rgba(239, 68, 68, 0.15);
  }

  .file-items-list {
    display: flex;
    flex-direction: column;
    gap: 5px;
    max-height: 220px;
    overflow-y: auto;
    padding-right: 2px;
  }

  .file-item-card {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border: 1px solid var(--border-color);
    border-radius: var(--radius-sm);
    background: var(--bg-surface-elevated);
    transition: border-color 0.12s ease;
  }

  .file-item-card.has-collision {
    border-color: rgba(245, 158, 11, 0.45);
    background: rgba(245, 158, 11, 0.06);
  }

  /* 拡張子バッジ */
  .file-ext-badge {
    font-family: var(--font-mono);
    font-size: 0.62rem;
    font-weight: 700;
    padding: 2px 5px;
    border-radius: 3px;
    flex-shrink: 0;
    text-align: center;
    min-width: 38px;
  }

  .badge-config {
    background: rgba(6, 182, 212, 0.18);
    color: #38bdf8;
    border: 1px solid rgba(6, 182, 212, 0.3);
  }

  .badge-code {
    background: rgba(99, 102, 241, 0.18);
    color: #a5b4fc;
    border: 1px solid rgba(99, 102, 241, 0.3);
  }

  .badge-doc {
    background: rgba(16, 185, 129, 0.18);
    color: #6ee7b7;
    border: 1px solid rgba(16, 185, 129, 0.3);
  }

  .badge-media {
    background: rgba(217, 70, 239, 0.18);
    color: #f0abfc;
    border: 1px solid rgba(217, 70, 239, 0.3);
  }

  .badge-file {
    background: rgba(148, 163, 184, 0.15);
    color: #cbd5e1;
    border: 1px solid rgba(148, 163, 184, 0.25);
  }

  /* ファイルメイン情報 */
  .file-info-main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .file-name-line {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .file-name-text {
    font-size: 0.76rem;
    font-weight: 600;
    color: var(--text-main);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .renamed-tag {
    font-size: 0.6rem;
    font-family: var(--font-mono);
    padding: 1px 4px;
    border-radius: 2px;
    background: rgba(168, 85, 247, 0.18);
    color: #d8b4fe;
    border: 1px solid rgba(168, 85, 247, 0.35);
    flex-shrink: 0;
  }

  .duplicate-tag {
    font-size: 0.6rem;
    font-family: var(--font-mono);
    padding: 1px 4px;
    border-radius: 2px;
    background: rgba(245, 158, 11, 0.2);
    color: #fbbf24;
    border: 1px solid rgba(245, 158, 11, 0.4);
    flex-shrink: 0;
  }

  .file-meta-line {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 0.68rem;
    font-family: var(--font-mono);
  }

  .file-parent-dir {
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .file-size {
    color: var(--accent-cyan);
    flex-shrink: 0;
  }

  .missing-warning {
    color: #f87171;
    font-size: 0.66rem;
    flex-shrink: 0;
  }

  /* インラインリネーム編集 */
  .inline-rename-row {
    display: flex;
    align-items: center;
    gap: 4px;
  }

  .input-inline-rename {
    flex: 1;
    padding: 2px 6px;
    font-size: 0.72rem;
    font-family: var(--font-mono);
    background: var(--bg-surface);
    border: 1px solid var(--accent-cyan);
    border-radius: var(--radius-sm);
    color: var(--text-main);
  }

  /* アクションボタン群 */
  .file-actions {
    display: flex;
    align-items: center;
    gap: 3px;
    flex-shrink: 0;
  }

  .btn-icon-action {
    background: transparent;
    border: none;
    color: var(--text-dim);
    cursor: pointer;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 4px;
    border-radius: 3px;
    transition: all 0.1s ease;
  }

  .btn-icon-action.edit:hover {
    color: var(--accent-cyan);
    background: rgba(56, 189, 248, 0.15);
  }

  .btn-icon-action.reset:hover {
    color: #c084fc;
    background: rgba(192, 132, 252, 0.15);
  }

  .btn-icon-action.delete:hover {
    color: #ef4444;
    background: rgba(239, 68, 68, 0.15);
  }

  .btn-icon-action.confirm {
    color: #10b981;
  }

  .btn-icon-action.confirm:hover {
    background: rgba(16, 185, 129, 0.2);
  }

  .btn-icon-action.cancel:hover {
    color: #ef4444;
    background: rgba(239, 68, 68, 0.15);
  }

  /* 共通セクションスタイル */
  .section {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .field-label {
    font-family: var(--font-mono);
    font-size: 0.78rem;
    font-weight: 600;
    color: var(--text-main);
  }

  .required {
    color: #f87171;
  }

  .section-desc {
    font-size: 0.72rem;
    color: var(--text-muted);
  }

  .input-full {
    width: 100%;
  }

  .input-add-group {
    display: flex;
    gap: 6px;
  }

  .input-add-group input {
    flex: 1;
  }

  .type-selector {
    display: flex;
    gap: 6px;
  }

  .type-btn {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    padding: 7px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
    color: var(--text-muted);
    font-family: var(--font-mono);
    font-size: 0.76rem;
    cursor: pointer;
    transition: all 0.12s ease;
  }

  .type-btn:hover {
    color: var(--text-main);
    border-color: var(--border-hover);
  }

  .type-btn.active {
    border-color: var(--accent-blue);
    background: rgba(59, 130, 246, 0.12);
    color: #60a5fa;
    font-weight: 600;
  }

  .category-pills {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }

  .cat-pill {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 3px 8px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: 0.72rem;
    cursor: pointer;
    transition: all 0.12s ease;
  }

  .cat-pill:hover {
    color: var(--text-main);
    border-color: var(--border-hover);
  }

  .cat-pill.active {
    border-color: var(--accent-purple);
    background: var(--accent-purple-bg);
    color: #d8b4fe;
    font-weight: 600;
  }

  .btn-cat-remove {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 1px 2px;
    margin-left: 3px;
    border-radius: 2px;
    color: var(--text-dim);
    transition: all 0.1s ease;
  }

  .btn-cat-remove:hover {
    color: #ef4444;
    background: rgba(239, 68, 68, 0.2);
  }

  .custom-cat-row {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 4px;
  }

  .input-sub {
    flex: 1;
    padding: 4px 6px;
    font-size: 0.75rem;
  }

  .destination-mode-selector {
    display: flex;
    gap: 6px;
    margin-bottom: 6px;
  }

  .dest-mode-btn {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    border: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
    color: var(--text-muted);
    font-family: var(--font-mono);
    font-size: 0.74rem;
    cursor: pointer;
    transition: all 0.12s ease;
  }

  .dest-mode-btn:hover {
    color: var(--text-main);
    border-color: var(--border-hover);
  }

  .dest-mode-btn.active {
    border-color: var(--accent-cyan);
    background: rgba(6, 182, 212, 0.12);
    color: #38bdf8;
    font-weight: 600;
  }

  .custom-dest-input-row {
    margin-bottom: 6px;
  }

  .dest-preview-box {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 6px 10px;
    border-radius: var(--radius-sm);
    background: rgba(15, 23, 42, 0.6);
    border: 1px dashed rgba(56, 189, 248, 0.3);
  }

  .preview-label {
    font-size: 0.68rem;
    color: var(--text-dim);
    font-family: var(--font-mono);
  }

  .preview-path {
    font-size: 0.74rem;
    color: #38bdf8;
    font-family: var(--font-mono);
    word-break: break-all;
  }

  .patterns-grid {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-bottom: 4px;
  }

  .pattern-chip {
    display: flex;
    align-items: center;
    gap: 4px;
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    color: #38bdf8;
    padding: 2px 6px;
    border-radius: var(--radius-sm);
    font-size: 0.72rem;
    font-family: var(--font-mono);
  }

  .btn-chip-remove {
    background: transparent;
    border: none;
    color: var(--text-dim);
    cursor: pointer;
    display: flex;
    align-items: center;
  }

  .btn-chip-remove:hover {
    color: #ef4444;
  }

  .checkbox-section {
    padding-top: 4px;
  }

  .checkbox-label {
    display: flex;
    align-items: center;
    gap: 6px;
    font-family: var(--font-mono);
    font-size: 0.76rem;
    color: var(--text-main);
    cursor: pointer;
  }

  .checkbox-label input[type="checkbox"] {
    accent-color: #2563eb;
  }

  .modal-footer {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    padding: 10px 14px;
    border-top: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
  }
</style>
