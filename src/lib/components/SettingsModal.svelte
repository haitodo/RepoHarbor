<script lang="ts">
  import { modalFocus } from '#lib/modalFocus.ts';
  import { invoke } from '@tauri-apps/api/core';
  import { openGithubUrl } from '#lib/utils.ts';
  import { X, Plus, Trash2, Folder, FolderOpen, Save, Key, Settings2, Code, Filter, HelpCircle, ExternalLink, ChevronDown, ChevronUp, Info, Tag, RotateCcw } from '@lucide/svelte';
  import type { AppConfig } from '#lib/types.ts';

  export let config: AppConfig;
  export let isOpen: boolean = false;
  export let onClose: () => void;
  export let onSave: (newConfig: AppConfig) => void;

  let localConfig: AppConfig = JSON.parse(JSON.stringify(config));
  let newPathInput: string = '';
  let newPatternInput: string = '';
  let newCategoryInput: string = '';
  let section: 'backup' | 'github' | 'rules' = 'backup';
  let showTokenGuide: boolean = false;

  let lastOpen: boolean = false;

  async function openGitHubTokenPage() {
    await openGithubUrl('https://github.com/settings/tokens/new?description=RepoHarbor&scopes=repo');
  }

  function refreshLocalConfig() {
    const cloned = JSON.parse(JSON.stringify(config));
    if (!cloned.userCategories || cloned.userCategories.length === 0) {
      cloned.userCategories = ['ドキュメント', '設定・環境', 'プロジェクト', 'メディア', 'その他'];
    }
    localConfig = cloned;
  }

  $: if (isOpen && !lastOpen) {
    lastOpen = true;
    refreshLocalConfig();
  } else if (!isOpen) {
    lastOpen = false;
  }

  function addScanPath() {
    const trimmed = newPathInput.trim();
    if (trimmed && !localConfig.scanPaths.includes(trimmed)) {
      localConfig = {
        ...localConfig,
        scanPaths: [...localConfig.scanPaths, trimmed]
      };
      newPathInput = '';
    }
  }

  async function browseAndAddScanPath() {
    try {
      const selected = await invoke<string | null>('select_folder', { defaultPath: newPathInput || null });
      if (selected && !localConfig.scanPaths.includes(selected)) {
        localConfig = {
          ...localConfig,
          scanPaths: [...localConfig.scanPaths, selected]
        };
      }
    } catch (e) {
      console.error('Folder selection failed:', e);
    }
  }

  async function browseBackupDestination() {
    try {
      const selected = await invoke<string | null>('select_folder', { defaultPath: localConfig.backupDestination || null });
      if (selected) {
        localConfig = {
          ...localConfig,
          backupDestination: selected
        };
      }
    } catch (e) {
      console.error('Folder selection failed:', e);
    }
  }

  function removeScanPath(index: number) {
    localConfig = {
      ...localConfig,
      scanPaths: localConfig.scanPaths.filter((_, i) => i !== index)
    };
  }

  function addExcludePattern() {
    const trimmed = newPatternInput.trim();
    if (trimmed && !localConfig.customExcludePatterns.includes(trimmed)) {
      localConfig = {
        ...localConfig,
        customExcludePatterns: [...localConfig.customExcludePatterns, trimmed]
      };
      newPatternInput = '';
    }
  }

  function removeExcludePattern(index: number) {
    localConfig = {
      ...localConfig,
      customExcludePatterns: localConfig.customExcludePatterns.filter((_, i) => i !== index)
    };
  }

  function addCategory() {
    const trimmed = newCategoryInput.trim();
    if (trimmed && !(localConfig.userCategories || []).includes(trimmed)) {
      localConfig = {
        ...localConfig,
        userCategories: [...(localConfig.userCategories || []), trimmed]
      };
      newCategoryInput = '';
    }
  }

  function removeCategory(index: number) {
    if ((localConfig.userCategories || []).length > 1) {
      localConfig = {
        ...localConfig,
        userCategories: (localConfig.userCategories || []).filter((_, i) => i !== index)
      };
    }
  }

  function resetCategories() {
    localConfig = {
      ...localConfig,
      userCategories: ['ドキュメント', '設定・環境', 'プロジェクト', 'メディア', 'その他']
    };
  }

  function handleSave() {
    onSave({
      ...localConfig,
      customTargets: config.customTargets || [],
      viewMode: config.viewMode || localConfig.viewMode || 'grid'
    });
    onClose();
  }
</script>

{#if isOpen}
  <div class="modal-overlay" use:modalFocus aria-label="設定" role="dialog" aria-modal="true" tabindex="-1" on:click|self={onClose} on:keydown={(e) => e.key === 'Escape' && onClose()}>
    <div class="modal-card geek-panel">
      <div class="modal-header">
        <div class="header-title">
          <Settings2 size={19} class="accent-icon" />
          <h2>設定</h2>
        </div>
        <button class="btn-icon" on:click={onClose} title="閉じる">
          <X size={16} />
        </button>
      </div>

      <nav class="settings-nav" aria-label="設定の分類">
        <button class:active={section === 'backup'} aria-pressed={section === 'backup'} on:click={() => section = 'backup'}><FolderOpen size={15}/>バックアップ</button>
        <button class:active={section === 'github'} aria-pressed={section === 'github'} on:click={() => section = 'github'}><Key size={15}/>GitHub</button>
        <button class:active={section === 'rules'} aria-pressed={section === 'rules'} on:click={() => section = 'rules'}><Filter size={15}/>分類・除外</button>
      </nav>
      <div class="modal-body">
        {#if section === 'backup'}
        <!-- バックアップ保存先 -->
        <div class="section">
          <div class="section-title">
            <FolderOpen size={13} class="sec-icon" />
            <h3>共通の保存先</h3>
          </div>
          <p class="section-desc">ミラー・リポジトリバックアップの保存先フォルダを指定します。</p>
          <div class="input-add-group">
            <input
              type="text"
              class="input-full"
              placeholder="E:\Backup\GitRepos"
              bind:value={localConfig.backupDestination}
            />
            <button class="btn btn-secondary" on:click={browseBackupDestination} title="ダイアログで保存先を選択">
              <FolderOpen size={13} /> 参照...
            </button>
          </div>
        </div>

        <!-- 探査パス一覧 -->
        <div class="section">
          <div class="section-title">
            <Folder size={13} class="sec-icon" />
            <h3>ローカルスキャン対象パス</h3>
          </div>
          <p class="section-desc">指定したフォルダと、その中にあるフォルダから Git リポジトリを探します。</p>
          
          <div class="path-list">
            {#each localConfig.scanPaths as path, index}
              <div class="list-item">
                <span class="path-val">{path}</span>
                <button class="btn-icon danger" on:click={() => removeScanPath(index)} title="削除">
                  <Trash2 size={12} />
                </button>
              </div>
            {/each}
          </div>

          <div class="input-add-group">
            <input 
              type="text" 
              placeholder="D:\Projects" 
              bind:value={newPathInput}
              on:keydown={(e) => e.key === 'Enter' && addScanPath()}
            />
            <button class="btn btn-secondary" on:click={browseAndAddScanPath} title="ダイアログでフォルダを選択">
              <FolderOpen size={13} /> 参照...
            </button>
            <button class="btn btn-secondary" on:click={addScanPath}>
              <Plus size={13} /> 追加
            </button>
          </div>
        </div>

        {:else if section === 'github'}
        <!-- GitHub API Token -->
        <div class="section">
          <div class="section-title">
            <Key size={13} class="sec-icon" />
            <h3>GitHub アクセストークン</h3>
          </div>
          <p class="section-desc">Privateリポジトリ取得やgh CLI無し環境用のPersonal Access Token (PAT)</p>
          <div class="input-with-icon">
            <input 
              type="password" 
              placeholder="ghp_xxxxxxxxxxxxxxxxxxxx" 
              bind:value={localConfig.githubToken}
            />
          </div>

          <div class="token-guide-actions">
            <button type="button" class="btn btn-secondary btn-sm" on:click={() => showTokenGuide = !showTokenGuide}>
              <HelpCircle size={12} /> {showTokenGuide ? '手順ガイドを閉じる' : '取得手順ガイドを見る'}
              {#if showTokenGuide}
                <ChevronUp size={12} />
              {:else}
                <ChevronDown size={12} />
              {/if}
            </button>
            <button type="button" class="btn btn-secondary btn-sm btn-github" on:click={openGitHubTokenPage} title="GitHubのトークン生成ページを開きます">
              <ExternalLink size={12} /> GitHubで生成画面を開く
            </button>
          </div>

          {#if showTokenGuide}
            <div class="token-guide-box geek-panel">
              <div class="guide-header">
                <Info size={13} class="info-icon" />
                <h4>GitHub Personal Access Token (PAT) の取得手順</h4>
              </div>
              <ol class="guide-steps">
                <li>
                  <span class="step-num">1</span>
                  <span>GitHubにログインした状態で上の <strong>[GitHubで生成画面を開く]</strong> ボタンをクリック（またはGitHub画面の <code>[Settings] &gt; [Developer settings] &gt; [Personal access tokens] &gt; [Tokens (classic)]</code> を開く）。</span>
                </li>
                <li>
                  <span class="step-num">2</span>
                  <span>Note に <code>RepoHarbor</code> などの用途名を入力し、有効期限（Expiration）を設定します。</span>
                </li>
                <li>
                  <span class="step-num">3</span>
                  <span><strong>権限スコープ (Select scopes) の指定:</strong>
                    <ul>
                      <li>Privateリポジトリを取得・バックアップする場合: <code>repo</code> にチェック。</li>
                      <li>Publicリポジトリのみ取得する場合: チェックなしで可（または <code>read:user</code>）。</li>
                    </ul>
                  </span>
                </li>
                <li>
                  <span class="step-num">4</span>
                  <span>ページ最下部の <strong>[Generate token]</strong> をクリックします。</span>
                </li>
                <li>
                  <span class="step-num">5</span>
                  <span>生成されたトークン文字列 (<code>ghp_...</code>) をコピーし、上の入力欄に貼り付けて <strong>[設定を保存]</strong> を押します。</span>
                </li>
              </ol>
            </div>
          {/if}
        </div>

        <!-- 除外トグル設定 -->
        <div class="section">
          <div class="section-title">
            <Filter size={13} class="sec-icon" />
            <h3>取得フィルター</h3>
          </div>
          <div class="checkbox-group">
            <label class="checkbox-label">
              <input type="checkbox" bind:checked={localConfig.excludeForks} />
              <span>フォークしたリポジトリを除外</span>
            </label>
            <label class="checkbox-label">
              <input type="checkbox" bind:checked={localConfig.excludeArchived} />
              <span>アーカイブ済みのリポジトリを除外</span>
            </label>
          </div>
        </div>

        {:else}
        <!-- カスタム除外 Glob パターン -->
        <div class="section">
          <div class="section-title">
            <Code size={13} class="sec-icon" />
            <h3>除外パターン (GLOB)</h3>
          </div>
          <p class="section-desc">バックアップ時にコピーを除外するワイルドカードパターン</p>
          
          <div class="patterns-grid">
            {#each localConfig.customExcludePatterns as pattern, index}
              <div class="pattern-chip">
                <span>{pattern}</span>
                <button class="btn-chip-remove" on:click={() => removeExcludePattern(index)}>
                  <X size={11} />
                </button>
              </div>
            {/each}
          </div>

          <div class="input-add-group">
            <input 
              type="text" 
              placeholder="例: *.tmp, logs/**, node_modules/**" 
              bind:value={newPatternInput}
              on:keydown={(e) => e.key === 'Enter' && addExcludePattern()}
            />
            <button class="btn btn-secondary" on:click={addExcludePattern}>
              <Plus size={13} /> 追加
            </button>
          </div>
        </div>

        <!-- ファイル・フォルダ カテゴリ一覧 (Categories) -->
        <div class="section">
          <div class="section-title">
            <Tag size={13} class="sec-icon" />
            <h3>ファイル・フォルダ カテゴリ一覧</h3>
          </div>
          <p class="section-desc">バックアップ対象の分類で使用するカテゴリの管理・追加・削除ができます。</p>
          
          <div class="patterns-grid">
            {#each (localConfig.userCategories || ['ドキュメント', '設定・環境', 'プロジェクト', 'メディア', 'その他']) as cat, index}
              <div class="pattern-chip">
                <span>{cat}</span>
                {#if (localConfig.userCategories || []).length > 1}
                  <button type="button" class="btn-chip-remove" on:click={() => removeCategory(index)} title={`「${cat}」を削除`}>
                    <X size={11} />
                  </button>
                {/if}
              </div>
            {/each}
          </div>

          <div class="input-add-group">
            <input 
              type="text" 
              placeholder="新しいカテゴリ名 (例: 業務資料, ゲームセーブ)" 
              bind:value={newCategoryInput}
              on:keydown={(e) => e.key === 'Enter' && addCategory()}
            />
            <button type="button" class="btn btn-secondary" on:click={addCategory} disabled={!newCategoryInput.trim()}>
              <Plus size={13} /> 追加
            </button>
            <button type="button" class="btn btn-secondary" on:click={resetCategories} title="初期プリセットに戻す">
              <RotateCcw size={12} /> リセット
            </button>
          </div>
        </div>
        {/if}
      </div>

      <div class="modal-footer">
        <button class="btn btn-secondary" on:click={onClose}>キャンセル</button>
        <button class="btn btn-primary" on:click={handleSave}>
          <Save size={13} /> 設定を保存
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .settings-nav {
    display: flex;
    gap: 5px;
    padding: 12px 20px;
    border-bottom: 1px solid var(--border-color);
    flex-wrap: wrap;
  }

  .settings-nav button {
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 7px 12px;
    border: 0;
    border-radius: 7px;
    color: var(--text-muted);
    font: inherit;
    font-size: 13px;
    background: transparent;
    cursor: pointer;
  }

  .settings-nav button:hover {
    background: var(--bg-surface-elevated);
  }

  .settings-nav .active {
    background: var(--accent-purple-bg);
    color: var(--lavender);
  }

  .section + .section {
    border-top: 1px solid var(--border-color);
    padding-top: 18px;
  }

  .modal-card {
    width: 100%;
    max-width: 700px;
    min-height: min(440px, 80dvh);
    max-height: 85vh;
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
    padding: 22px;
    flex: 1;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 16px;
    background: var(--bg-surface);
  }

  .section-title {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 3px;
  }

  :global(.sec-icon) {
    color: var(--accent-blue);
  }

  .section h3 {
    font-family: var(--font-sans);
    font-size: 0.95rem;
    font-weight: 650;
    letter-spacing: 0.03em;
    color: var(--text-main);
  }

  .section-desc {
    font-size: 0.75rem;
    color: var(--text-muted);
    margin: 4px 0 12px;
  }

  .path-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 6px;
  }

  .list-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 4px 8px;
    background: var(--bg-input);
    border: 1px solid var(--border-color);
    border-radius: var(--radius-sm);
    font-size: 0.78rem;
  }

  .path-val {
    font-family: var(--font-mono);
    color: var(--text-muted);
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .danger:hover {
    color: #ef4444;
  }

  .input-add-group {
    display: flex;
    gap: 5px;
  }

  .input-full {
    flex: 1;
  }

  .input-add-group input {
    flex: 1;
  }

  .input-with-icon input {
    width: 100%;
  }

  .checkbox-group {
    display: flex;
    flex-direction: column;
    gap: 5px;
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

  .patterns-grid {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
    margin-bottom: 6px;
  }

  .pattern-chip {
    display: flex;
    align-items: center;
    gap: 4px;
    background: var(--accent-purple-bg);
    border: 1px solid rgba(168, 85, 247, 0.3);
    color: #d8b4fe;
    padding: 2px 6px;
    border-radius: var(--radius-sm);
    font-size: 0.74rem;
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

  .modal-footer {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    padding: 10px 14px;
    border-top: 1px solid var(--border-color);
    background: var(--bg-surface-elevated);
  }

  .token-guide-actions {
    display: flex;
    gap: 8px;
    margin-top: 6px;
  }

  .btn-sm {
    padding: 4px 8px;
    font-size: 0.73rem;
  }

  .btn-github {
    color: #38bdf8;
    border-color: rgba(56, 189, 248, 0.3);
  }

  .btn-github:hover {
    background: rgba(56, 189, 248, 0.1);
  }

  .token-guide-box {
    margin-top: 8px;
    padding: 10px 12px;
    background: var(--bg-surface-elevated);
    border: 1px solid var(--border-color);
    border-radius: var(--radius-sm);
    font-size: 0.75rem;
  }

  .guide-header {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 8px;
    color: var(--accent-cyan);
  }

  .guide-header h4 {
    font-size: 0.78rem;
    font-weight: 600;
    margin: 0;
  }

  .guide-steps {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .guide-steps li {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    line-height: 1.4;
    color: var(--text-main);
  }

  .step-num {
    background: #1e293b;
    color: #38bdf8;
    border: 1px solid #334155;
    font-weight: 700;
    font-family: var(--font-mono);
    width: 18px;
    height: 18px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    font-size: 0.68rem;
    flex-shrink: 0;
    margin-top: 1px;
  }

  .guide-steps ul {
    margin: 4px 0 0 0;
    padding-left: 16px;
    color: var(--text-muted);
  }

  .guide-steps code {
    font-family: var(--font-mono);
    background: rgba(255, 255, 255, 0.07);
    padding: 1px 4px;
    border-radius: 3px;
    color: #e2e8f0;
    font-size: 0.72rem;
  }
</style>

