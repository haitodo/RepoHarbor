<script lang="ts">
  export let name: string;
  export let syncDeletions: boolean;
  export let disabled: boolean;
  export let onChange: (enabled: boolean) => void;
</script>

<select aria-label={name + 'のバックアップ方式'} title="バックアップ方式" {disabled}
  value={syncDeletions ? 'sync' : 'keep'} on:change={event => {
    const enabled = event.currentTarget.value === 'sync';
    event.currentTarget.value = syncDeletions ? 'sync' : 'keep';
    onChange(enabled);
  }}>
  <option value="keep">削除を反映しない</option>
  <option value="sync">削除を反映する</option>
</select>

<style>
  select {
    max-width: 100%;
    padding: 3px 4px;
    border: 1px solid var(--border-color);
    border-radius: 4px;
    background: var(--bg-input);
    color: var(--text-main);
    font-size: 11px;
  }
</style>
