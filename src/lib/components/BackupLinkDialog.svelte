<script lang="ts">
  import { modalFocus } from '#lib/modalFocus.ts';
  import type { BackupChoice, ExistingBackup, MatchedRepo } from '#lib/types.ts';

  export let repo: MatchedRepo;
  export let backups: ExistingBackup[];
  export let onChoose: (choice: BackupChoice | null) => void;

  $: suggested = backups.filter(b => b.suggestedFor.includes(repo.id));
  $: others = backups.filter(b => !b.suggestedFor.includes(repo.id));
  let showAll = false;
  let selected = '';
  $: selection = backups.find(b => b.folder === selected);
  $: visible = showAll || !suggested.length ? [...suggested, ...others] : suggested;
</script>

<svelte:window on:keydown={e => { if (e.key === 'Escape') onChoose(null); }} />
<div class="modal-overlay">
  <div class="modal-card geek-panel" role="dialog" aria-modal="true" aria-labelledby="link-title" tabindex="-1" use:modalFocus>
    <h2 id="link-title">バックアップの引き継ぎ</h2>
    <p>このコピー元の更新先を選んでください。</p>
    <strong class="source">{repo.localPath}</strong>
    {#if repo.backupFolder}<p class="source">現在の保存先　Repositories/{repo.backupFolder}</p>{/if}
    <fieldset>
      <legend>既存の保存先</legend>
      <div class="choices">
        {#each visible as backup (backup.folder)}
          <label>
            <input type="radio" name="backup-folder" value={backup.folder} bind:group={selected}>
            <span>
              <b>Repositories/{backup.folder}</b>
              {#if backup.previousPath}<small>以前のコピー元　{backup.previousPath}</small>{/if}
              {#if backup.githubRepo}<small>GitHub　{backup.githubRepo}</small>{/if}
              {#if backup.lastBackup}<small>最終保存　{new Date(backup.lastBackup).toLocaleString('ja-JP')}</small>{/if}
            </span>
          </label>
        {/each}
      </div>
      {#if suggested.length && others.length && !showAll}
        <button class="btn" on:click={() => showAll = true}>他の保存先も表示 ({others.length})</button>
      {/if}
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
  .choices { max-height: 40dvh; overflow: auto; margin-bottom: 6px; }
  label { display: flex; align-items: baseline; gap: 10px; border-bottom: 1px solid var(--border-color); padding: 9px 4px; cursor: pointer; }
  small { display: block; }
  footer { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; }
</style>
