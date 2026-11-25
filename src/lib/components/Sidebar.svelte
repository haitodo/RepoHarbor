<script lang="ts">
  import { Anchor, LayoutDashboard, GitBranch, Folders, History, Settings2, CloudDownload, CircleArrowUp, Monitor } from '@lucide/svelte';
  import { version } from '../../../package.json';
  import type { LibraryView } from '#lib/types.ts';

  export let active: LibraryView;
  export let gitCount: number;
  export let fileCount: number;
  export let needed: number;
  export let busy: boolean;
  export let onNavigate: (view: LibraryView) => void;
  export let onFetch: () => void;
  export let onLogs: () => void;
  export let onSettings: () => void;

  $: links = [
    { id: 'all' as const, label: '概要', icon: LayoutDashboard, count: null },
    { id: 'git' as const, label: 'Git リポジトリ', icon: GitBranch, count: gitCount },
    { id: 'custom' as const, label: 'ファイル・フォルダ', icon: Folders, count: fileCount },
    { id: 'needed' as const, label: '要バックアップ', icon: CircleArrowUp, count: needed }
  ];
</script>

<aside class="sidebar">
  <div class="brand" title="RepoHarbor"><span class="brand-icon"><Anchor size={23} strokeWidth={2.2}/></span><strong>RepoHarbor</strong></div>
  <nav aria-label="メインナビゲーション">
    <p class="group-label">ワークスペース</p>
    {#each links as item}
      <button class="nav-link" class:current={active === item.id} aria-current={active === item.id ? 'page' : undefined} title={item.label} on:click={() => onNavigate(item.id)}>
        <svelte:component this={item.icon} size={17}/><span>{item.label}</span>
        {#if item.count !== null}<small>{item.count}</small>{/if}
      </button>
    {/each}
    <p class="group-label second">ツール</p>
    <button class="nav-link" title="GitHub から取得" disabled={busy} on:click={onFetch}><CloudDownload size={17}/><span>GitHub から取得</span></button>
    <button class="nav-link" title="実行ログ" on:click={onLogs}><History size={17}/><span>実行ログ</span></button>
  </nav>
  <div class="bottom">
    <button class="nav-link" title="設定" on:click={onSettings}><Settings2 size={17}/><span>設定</span></button>
    <div class="device" title={'ローカル環境 · v' + version}><Monitor size={16}/><span>ローカル環境</span><small>v{version}</small></div>
  </div>
</aside>

<style>
  .sidebar {
    background: var(--sidebar);
    display: flex;
    flex-direction: column;
    gap: 32px;
    padding: 27px 14px 14px;
    border-right: 1px solid var(--border-color);
    min-height: 0;
    overflow-y: auto;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 11px;
    padding: 0 9px;
    font-family: Inter, 'Segoe UI', sans-serif;
  }

  .brand strong {
    font-size: 22px;
    letter-spacing: -1px;
    font-weight: 650;
  }

  .brand-icon {
    width: 37px;
    height: 37px;
    border-radius: 12px;
    display: grid;
    place-items: center;
    background: var(--lavender);
    color: #2b203c;
  }

  .group-label {
    color: var(--text-dim);
    font-size: 11px;
    font-weight: 650;
    padding: 0 12px;
    margin-bottom: 10px;
  }

  .second {
    margin-top: 32px;
  }

  .nav-link {
    border: 0;
    background: transparent;
    color: var(--text-muted);
    width: 100%;
    display: flex;
    align-items: center;
    gap: 11px;
    padding: 10px 12px;
    min-height: 40px;
    text-align: left;
    border-radius: 8px;
    font: inherit;
    font-size: 13px;
    cursor: pointer;
    margin: 2px 0;
  }

  .nav-link:hover {
    background: var(--bg-surface-elevated);
    color: var(--text-main);
  }

  .nav-link.current {
    background: #34303e;
    color: #e4d6fc;
    font-weight: 650;
  }

  .nav-link small {
    margin-left: auto;
    font-size: 11px;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }

  .nav-link:disabled {
    opacity: .5;
  }

  .bottom {
    margin-top: auto;
  }

  .device {
    border-top: 1px solid var(--border-color);
    margin-top: 10px;
    padding: 18px 10px 4px;
    display: flex;
    align-items: center;
    gap: 9px;
    color: var(--text-dim);
    font-size: 11px;
  }

  .device small {
    margin-left: auto;
  }

  @media (max-width: 960px) {
    .sidebar {
      padding: 22px 8px 12px;
    }

    .brand, .nav-link, .device {
      justify-content: center;
      padding-left: 0;
      padding-right: 0;
    }

    .brand strong, .group-label, .nav-link span, .nav-link small, .device span, .device small {
      display: none;
    }

    .nav-link {
      margin-bottom: 5px;
    }

    .second + button {
      margin-top: 26px;
    }
  }
</style>
