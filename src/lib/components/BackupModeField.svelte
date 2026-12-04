<script lang="ts">
  export let syncDeletions: boolean;
  export let disabled = false;
</script>

<label>
  バックアップ方式
  <select bind:value={syncDeletions} {disabled} aria-describedby="backup-mode-help">
    <option value={false}>削除を反映しない</option>
    <option value={true}>削除を反映する</option>
  </select>
</label>
<p id="backup-mode-help">{syncDeletions
  ? '保存元から消えた項目を保存先から退避します。初回の同期では退避する項目を確認できます。'
  : '保存元から消えた項目も保存先に残します。'}</p>

<style>
  label { display: grid; gap: 5px; font-size: 0.8rem; font-weight: 600; }
  p { color: var(--text-muted); font-size: 0.78rem; margin-top: 4px; }
  select {
    width: 100%;
    padding: 7px 10px;
    border: 1px solid var(--border-color);
    border-radius: 4px;
    background: var(--bg-input);
    color: var(--text-main);
    font: inherit;
  }
</style>
