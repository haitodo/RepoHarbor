import type { MatchedRepo } from '#lib/types.ts';

const dateFormat = new Intl.DateTimeFormat('ja-JP', {
  year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit'
});

export function formatBackupTime(value: string | null | undefined, empty: string) {
  if (!value) return empty;
  const timestamp = Date.parse(value);
  return Number.isNaN(timestamp) ? '日時不明' : dateFormat.format(timestamp);
}

export function repoBackupDisplay(repo: MatchedRepo) {
  return {
    updateTarget: repo.localPath ? 'ローカル' : 'GitHub ミラー',
    localSaved: repo.localPath || repo.localLastBackup ? formatBackupTime(repo.localLastBackup, '未保存') : null,
    mirrorFetched: repo.owner || repo.source !== 'Local' || repo.githubMirrorLastFetched
      ? formatBackupTime(repo.githubMirrorLastFetched, '未取得') : null
  };
}
