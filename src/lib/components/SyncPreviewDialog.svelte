<script lang="ts">
  import { modalFocus } from '#lib/modalFocus.ts';
  import type { SyncPreview } from '#lib/types.ts';

  export let preview: SyncPreview;
  export let onChoose: (approved: boolean) => void;
</script>

<div class="modal-overlay">
  <div class="modal-card geek-panel" role="dialog" aria-modal="true" aria-labelledby="sync-title"
    tabindex="-1" use:modalFocus on:keydown={event => { if (event.key === 'Escape') onChoose(false); }}>
    <h2 id="sync-title">初回同期の確認</h2>
    <strong>{preview.name}</strong>
    <p>保存先 <code>{preview.destination}</code></p>
    {#if preview.items.length}
      <p>保存先の次の項目を、同期フォルダの外へ退避します。</p>
      <ul aria-label="退避対象">
        {#each preview.items as item}
          <li><code>{item}</code></li>
        {/each}
      </ul>
      <p>{preview.items.length}件</p>
    {:else}
      <p>今回の退避対象はありません。</p>
    {/if}
    <footer>
      <button class="btn" on:click={() => onChoose(false)}>この対象をキャンセル</button>
      <button class="btn btn-primary" on:click={() => onChoose(true)}>同期する</button>
    </footer>
  </div>
</div>

<style>
  .modal-card { display: grid; gap: 12px; width: min(100%, 560px); max-height: 90dvh; padding: 22px; overflow: auto; }
  h2 { font-size: 18px; }
  p { color: var(--text-muted); }
  code { overflow-wrap: anywhere; }
  ul { max-height: 35dvh; overflow: auto; padding: 8px 12px 8px 28px; border: 1px solid var(--border-color); border-radius: 6px; }
  li + li { margin-top: 6px; }
  footer { display: flex; justify-content: flex-end; flex-wrap: wrap; gap: 8px; margin-top: 6px; }
</style>
