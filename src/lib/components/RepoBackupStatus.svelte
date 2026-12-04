<script lang="ts">
  import type { MatchedRepo } from '#lib/types.ts';

  export let repo: MatchedRepo;

  const dateFormat = new Intl.DateTimeFormat('ja-JP', {
    year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit'
  });

  function formatDate(value: string | null | undefined, empty: string) {
    if (!value) return empty;
    const timestamp = Date.parse(value);
    return Number.isNaN(timestamp) ? '日時不明' : dateFormat.format(timestamp);
  }
</script>

<div class="backup-status">
  <div class="backup-detail">
    <span>更新対象</span>
    <strong>{repo.localPath ? (repo.localGitStatus === 'Offline' ? 'ローカル（非接続）' : 'ローカル') : 'GitHub ミラー'}</strong>
  </div>
  {#if repo.localPath || repo.localLastBackup}
    <div class="backup-detail">
      <span>ローカル最終保存</span>
      <span>{formatDate(repo.localLastBackup, '未保存')}</span>
    </div>
  {/if}
  {#if repo.owner || repo.source !== 'Local' || repo.githubMirrorLastFetched}
    <div class="backup-detail">
      <span title="GitHub ミラーの最終取得日時">ミラー最終取得</span>
      <span>{formatDate(repo.githubMirrorLastFetched, '未取得')}</span>
    </div>
  {/if}
</div>

<style>
  .backup-status {
    color: var(--text-muted);
    display: grid;
    gap: 1px;
    font-size: 0.7rem;
    line-height: 1.35;
    white-space: normal;
  }

  .backup-detail {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    column-gap: 5px;
  }

  strong {
    color: var(--text-main);
    font-weight: 600;
  }
</style>
