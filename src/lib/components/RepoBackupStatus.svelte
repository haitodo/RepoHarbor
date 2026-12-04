<script lang="ts">
  import type { MatchedRepo } from '#lib/types.ts';
  import { repoBackupDisplay } from '#lib/backupDisplay.ts';

  export let repo: MatchedRepo;

  $: backup = repoBackupDisplay(repo);
</script>

<dl class="backup-status">
  {#if backup.localSaved}
    <div>
      <dt>ローカル最終保存 {#if repo.localPath}<strong>更新対象</strong>{/if}</dt>
      <dd>{backup.localSaved}</dd>
    </div>
  {/if}
  {#if backup.mirrorFetched}
    <div>
      <dt>ミラー最終取得 {#if !repo.localPath}<strong>更新対象</strong>{/if}</dt>
      <dd>{backup.mirrorFetched}</dd>
    </div>
  {/if}
</dl>

<style>
  .backup-status {
    color: var(--text-muted);
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    font-size: 0.72rem;
    font-variant-numeric: tabular-nums;
  }

  dt { color: var(--text-dim); }
  dd { color: var(--text-main); white-space: nowrap; }

  strong {
    color: var(--accent-cyan);
    font-size: 0.65rem;
  }
</style>
