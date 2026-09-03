<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import { X, Folder, File, FolderOpen, Save, Plus, Tag, FileText, Check, Code, HardDrive } from 'lucide-svelte';
  import type { CustomBackupTarget } from '$lib/types';

  export let isOpen: boolean = false;
  export let target: CustomBackupTarget | null = null;
  export let defaultType: 'folder' | 'file' = 'folder';
  export let globalBackupDest: string = '';
  export let userCategories: string[] = ['ドキュメント', '設定・環境', 'プロジェクト', 'メディア', 'その他'];
  export let onUpdateCategories: ((cats: string[]) => void) | undefined = undefined;
  export let onClose: () => void;
  export let onSave: (target: CustomBackupTarget) => void;

  let isDirectory: boolean = defaultType === 'folder';
  let name: string = '';
  let path: string = '';
  let category: string = 'ドキュメント';
  let newCategoryInput: string = '';
  let description: string = '';
  let enabled: boolean = true;
  let customExcludes: string[] = [];
  let newExcludeInput: string = '';
  let useCustomDestination: boolean = false;
  let customDestination: string = '';
  let lastOpen: boolean = false;
  let lastTargetId: string | null | undefined = undefined;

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

  function initForm() {
    if (target) {
      isDirectory = target.isDirectory;
      name = target.name;
      path = target.path;
      category = normalizeCategory(target.category);
      description = target.description || '';
      enabled = target.enabled;
      customExcludes = [...(target.customExcludes || [])];
      useCustomDestination = !!(target.customDestination && target.customDestination.trim());
      customDestination = target.customDestination || '';
    } else {
      isDirectory = defaultType === 'folder';
      name = '';
      path = '';
      category = categoriesList[0] || 'ドキュメント';
      description = '';
      enabled = true;
      customExcludes = isDirectory ? ['*.tmp', '.cache/**', 'node_modules/**'] : [];
      useCustomDestination = false;
      customDestination = '';
    }
    newCategoryInput = '';
  }

  // モーダルが開かれたとき、または編集対象ターゲットが切り替わったときにフォームを同期・初期化
  $: if (isOpen && (!lastOpen || target?.id !== lastTargetId)) {
    lastOpen = true;
    lastTargetId = target?.id;
    initForm();
  } else if (!isOpen) {
    lastOpen = false;
    lastTargetId = undefined;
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

  $: effectiveCategory = category ? normalizeCategory(category) : 'ドキュメント';
  $: targetBaseName = name.trim() || (path ? extractBasename(path) : '未設定');
  $: fileBaseName = path ? extractBasename(path) : 'ファイル';

  $: resolvedPreviewPath = (() => {
    if (useCustomDestination) {
      if (!customDestination.trim()) {
        return '(個別保存先フォルダを指定してください)';
      }
      const cleanDest = customDestination.trim().replace(/[\\/]+$/, '');
      if (isDirectory) {
        return `${cleanDest}\\${targetBaseName}\\...`;
      } else {
        return `${cleanDest}\\${fileBaseName}`;
      }
    } else {
      const cleanGlobal = (globalBackupDest || '').trim().replace(/[\\/]+$/, '');
      const prefix = cleanGlobal || '<共通保存先未設定>';
      if (isDirectory) {
        return `${prefix}\\Files\\${effectiveCategory}\\${targetBaseName}\\...`;
      } else {
        return `${prefix}\\Files\\${effectiveCategory}\\${targetBaseName}\\${fileBaseName}`;
      }
    }
  })();

  async function browsePath() {
    try {
      let selected: string | null = null;
      if (isDirectory) {
        selected = await invoke<string | null>('select_folder', { defaultPath: path || null });
      } else {
        selected = await invoke<string | null>('select_file', { defaultPath: path || null });
      }

      if (selected) {
        path = selected;
        if (!name.trim()) {
          name = extractBasename(selected);
        }
      }
    } catch (e) {
      console.error('パス選択エラー:', e);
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
      alert('名称を入力してください。');
      return;
    }
    if (!path.trim()) {
      alert('対象パスを指定してください。');
      return;
    }

    const finalCategory = category ? normalizeCategory(category) : 'ドキュメント';

    const updatedTarget: CustomBackupTarget = {
      id: target?.id || `target-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      name: name.trim(),
      path: path.trim(),
      isDirectory,
      category: finalCategory,
      description: description.trim() || undefined,
      enabled,
      customExcludes,
      lastBackup: target?.lastBackup,
      lastStatus: target?.lastStatus,
      lastCopiedFiles: target?.lastCopiedFiles || 0,
      lastTotalFiles: target?.lastTotalFiles || 0,
      lastBytesCopied: target?.lastBytesCopied || 0,
      needsBackup: target ? target.needsBackup : true,
      backupPath: target?.backupPath,
      customDestination: useCustomDestination && customDestination.trim() ? customDestination.trim() : null,
    };

    onSave(updatedTarget);
    onClose();
  }
</script>

{#if isOpen}
  <div class="modal-overlay" role="dialog" aria-modal="true" tabindex="-1" on:click|self={onClose} on:keydown={(e) => e.key === 'Escape' && onClose()}>
    <div class="modal-card geek-panel">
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
        <!-- 種別切り替え (新規時のみ選択可能) -->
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
              <span>単一ファイル（個別差分）</span>
            </button>
          </div>
        </div>

        <!-- 対象パス -->
        <div class="section">
          <label class="field-label" for="target-path">対象パス <span class="required">*</span></label>
          <div class="input-add-group">
            <input 
              id="target-path"
              type="text" 
              class="input-full" 
              placeholder={isDirectory ? "例: D:\\Documents\\Work" : "例: C:\\Users\\user\\.env"} 
              bind:value={path}
              on:blur={() => { if (!name.trim() && path.trim()) name = extractBasename(path); }}
            />
            <button type="button" class="btn btn-secondary" on:click={browsePath} title="ダイアログで参照">
              <FolderOpen size={13} /> 参照...
            </button>
          </div>
        </div>

        <!-- 表示名 -->
        <div class="section">
          <label class="field-label" for="target-name">表示名 <span class="required">*</span></label>
          <input 
            id="target-name"
            type="text" 
            class="input-full" 
            placeholder={isDirectory ? "例: 業務ドキュメント" : "例: 本番環境設定ファイル"} 
            bind:value={name}
          />
        </div>

        <!-- カテゴリ分類 -->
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

        <!-- 保存先ストレージ / ディレクトリ設定 -->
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
            <span class="preview-label">実際の保存先パス:</span>
            <span class="preview-path" title={resolvedPreviewPath}>
              {resolvedPreviewPath}
            </span>
          </div>
        </div>

        <!-- 説明・メモ -->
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

        <!-- フォルダ時の除外パターン -->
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

        <!-- 有効フラグ -->
        <div class="section checkbox-section">
          <label class="checkbox-label">
            <input type="checkbox" bind:checked={enabled} />
            <span>一括バックアップ対象として有効にする</span>
          </label>
        </div>
      </div>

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
    max-width: 580px;
    max-height: 88vh;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }

  .modal-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 10px 14px;
    border-bottom: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
  }

  .header-title {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .header-title h2 {
    font-family: var(--font-mono);
    font-size: 0.9rem;
    font-weight: 600;
    color: var(--text-main);
  }

  :global(.accent-icon) {
    color: var(--accent-cyan);
  }

  .modal-body {
    padding: 14px;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 14px;
    background: var(--bg-surface);
  }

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
