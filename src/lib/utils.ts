import { openUrl } from '@tauri-apps/plugin-opener';
import { invoke } from '@tauri-apps/api/core';
import type { MatchedRepo } from '#lib/types.ts';

/**
 * リポジトリ情報から GitHub の Web URL を取得する
 */
export function getGithubUrl(repo: MatchedRepo): string | null {
  // 1. remoteUrl が存在する場合のパース
  if (repo.remoteUrl && repo.remoteUrl.trim()) {
    let url = repo.remoteUrl.trim();
    // 末尾の .git やスラッシュを除去
    url = url.replace(/\.git\/?$/, '').replace(/\/$/, '');

    // SSH 形式: git@github.com:owner/repo や git@custom-alias:owner/repo
    const sshMatch = url.match(/^git@[^:]+:(.+)$/);
    if (sshMatch) {
      return `https://github.com/${sshMatch[1]}`;
    }

    // ssh:// または git:// プロトコル
    const protoMatch = url.match(/^(?:ssh|git):\/\/(?:git@)?[^\/]+\/(.+)$/);
    if (protoMatch) {
      return `https://github.com/${protoMatch[1]}`;
    }

    // HTTP / HTTPS URL
    if (url.startsWith('http://') || url.startsWith('https://')) {
      if (url.startsWith('http://')) {
        url = 'https://' + url.slice(7);
      }
      return url;
    }
  }

  // 2. owner と name が揃っている場合
  if (repo.owner && repo.name) {
    return `https://github.com/${repo.owner}/${repo.name}`;
  }

  // 3. name 自体に "owner/name" が含まれる場合
  if (repo.name && repo.name.includes('/')) {
    return `https://github.com/${repo.name}`;
  }

  return null;
}

/**
 * URL を既定のブラウザで開く（plugin-opener 失敗時は Tauri カスタムコマンドへフォールバック）
 */
export async function openGithubUrl(
  url: string,
  onShowToast?: (msg: string, type: 'error' | 'info') => void
): Promise<void> {
  if (!url) {
    if (onShowToast) {
      onShowToast('GitHubのURLが設定されていません。', 'info');
    }
    return;
  }

  try {
    await openUrl(url);
  } catch (e) {
    console.warn('plugin-opener によるURLオープンに失敗。カスタムコマンドを試行します:', e);
    try {
      await invoke('open_external_url', { url });
    } catch (err) {
      console.error('URLオープンに失敗しました:', err);
      if (onShowToast) {
        onShowToast('ブラウザでURLを開くことができませんでした。', 'error');
      }
    }
  }
}
