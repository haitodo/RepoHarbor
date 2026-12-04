<script lang="ts">
  import { modalFocus } from '#lib/modalFocus.ts';
  import type { MatchedRepo } from '#lib/types.ts';
  import BackupModeField from './BackupModeField.svelte';

  export let repo: MatchedRepo;
  export let saving: boolean;
  export let onClose: () => void;
  export let onSave: (enabled: boolean) => Promise<void>;

  let syncDeletions = repo.syncDeletions;
  let error = '';

  async function save() {
    if (saving || syncDeletions === repo.syncDeletions) return;
    error = '';
    try {
      await onSave(syncDeletions);
      onClose();
    } catch (e) {
      error = `設定を保存できませんでした。 ${e}`;
    }
  }
</script>

<div class="modal-overlay">
  <div class="modal-card geek-panel" role="dialog" aria-modal="true" aria-labelledby="repo-settings-title"
    tabindex="-1" use:modalFocus on:keydown={e => { if (e.key === 'Escape' && !saving) onClose(); }}>
    <header>
      <h2 id="repo-settings-title">リポジトリの設定</h2>
      <p>{repo.owner ? `${repo.owner}/${repo.name}` : repo.name}</p>
      {#if repo.localPath}<small>{repo.localPath}</small>{/if}
    </header>
    <div><BackupModeField bind:syncDeletions disabled={saving} /></div>
    {#if error}<p role="alert">{error}</p>{/if}
    <footer>
      <button class="btn" disabled={saving} on:click={onClose}>キャンセル</button>
      <button class="btn btn-primary" disabled={saving || syncDeletions === repo.syncDeletions} on:click={save}>
        {saving ? '保存中…' : '保存'}
      </button>
    </footer>
  </div>
</div>

<style>
  .modal-card { display: grid; gap: 18px; width: min(100%, 440px); padding: 22px; max-height: 90dvh; overflow: auto; }
  h2 { font-size: 1.1rem; margin-bottom: 6px; }
  header { overflow-wrap: anywhere; }
  small { color: var(--text-muted); }
  [role=alert] { color: var(--accent-red); }
  footer { display: flex; justify-content: flex-end; gap: 8px; }
</style>
