<script lang="ts">
  import { modalFocus } from '#lib/modalFocus.ts';
  import type { BackupChoice, ExistingBackup, MatchedRepo } from '#lib/types.ts';

  export let repo: MatchedRepo;
  export let backups: ExistingBackup[];
  export let onChoose: (choice: BackupChoice | null) => void;

  // A fresh dialog uses the same candidates as the backup operation, including renamed clones.
  let query: string | null = null;
  let selected = '';

  function searchText(value: string) {
    return value.trim().toLowerCase().replaceAll('\\', '/');
  }

  function filterBackups(value: string) {
    query = value;
    selected = '';
  }

  $: needle = searchText(query ?? '');
  $: visible = query === null
    ? backups.filter(b => b.suggestedFor.includes(repo.id))
    : backups.filter(b => !needle || [b.folder, b.previousPath, b.githubRepo]
        .some(value => value && searchText(value).includes(needle)));
  $: selection = query === null && visible.length === 1
    ? visible[0]
    : visible.find(b => b.folder === selected);
</script>

<svelte:window on:keydown={e => { if (e.key === 'Escape') onChoose(null); }} />
<div class="modal-overlay">
  <div class="modal-card geek-panel" role="dialog" aria-modal="true" aria-labelledby="link-title" tabindex="-1" use:modalFocus>
    <h2 id="link-title">バックアップの引き継ぎ</h2>
    <p>このコピー元の更新先を選んでください。</p>
    <strong class="source">{repo.localPath}</strong>
    {#if repo.backupFolder}<p class="source">現在の保存先　Repositories/{repo.backupFolder}</p>{/if}
    <fieldset>
      <legend>既存の保存先 <span aria-live="polite">（{visible.length} / {backups.length}件）</span></legend>
      <div class="filter">
        <input type="text" aria-label="引き継ぎ先を絞り込み" placeholder="保存先名・以前のパス・GitHub 名で検索"
          value={query ?? repo.name} on:input={e => filterBackups(e.currentTarget.value)} />
        <button class="btn" disabled={query !== null && !needle} on:click={() => filterBackups('')}>すべて表示</button>
      </div>
      <div class="choices">
        {#each visible as backup (backup.folder)}
          <label>
            <input type="radio" name="backup-folder" value={backup.folder}
              checked={selection?.folder === backup.folder} on:change={() => selected = backup.folder}>
            <span>
              <b>Repositories/{backup.folder}</b>
              {#if backup.previousPath}<small>以前のコピー元　{backup.previousPath}</small>{/if}
              {#if backup.githubRepo}<small>GitHub　{backup.githubRepo}</small>{/if}
              {#if backup.lastBackup}<small>最終保存　{new Date(backup.lastBackup).toLocaleString('ja-JP')}</small>{/if}
            </span>
          </label>
        {:else}
          <p class="empty">一致する保存先がありません。</p>
        {/each}
      </div>
    </fieldset>
    <footer>
      <button class="btn" on:click={() => onChoose(null)}>キャンセル</button>
      {#if !repo.backupFolder}<button class="btn" on:click={() => onChoose({ kind: 'new' })}>新規で保存</button>{/if}
      <button class="btn btn-primary" disabled={!selection} on:click={() => selection && onChoose({ kind: 'existing', folder: selection.folder, stateKey: selection.stateKey })}>引き継いで保存</button>
    </footer>
  </div>
</div>

<style>
  .modal-card { width: min(100%, 540px); max-height: 90dvh; padding: 22px; display: flex; flex-direction: column; gap: 10px; overflow: auto; }
  h2 { font-size: 18px; }
  p, small { color: var(--text-muted); }
  .source, label span { overflow-wrap: anywhere; }
  .source { font-family: var(--font-mono); }
  fieldset { min-width: 0; border: 0; margin: 6px 0; }
  legend { margin-bottom: 6px; }
  .filter { display: flex; align-items: center; gap: 8px; }
  .filter input { min-width: 0; flex: 1; }
  .empty { padding: 12px 0; }
  .choices { max-height: 40dvh; overflow: auto; margin-bottom: 6px; }
  label { display: flex; align-items: baseline; gap: 10px; border-bottom: 1px solid var(--border-color); padding: 9px 4px; cursor: pointer; }
  small { display: block; }
  footer { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; }
</style>
