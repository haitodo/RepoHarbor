<script lang="ts">
  import { ArrowRight, ArrowUpRight, CalendarDays, CircleArrowUp, FilePlus2, FolderPlus, FolderSearch, HardDrive, Layers3, PanelLeft, Play, Search, X } from '@lucide/svelte';
  import type { LibraryView } from '#lib/types.ts';

  export let active: LibraryView;
  export let searchQuery: string;
  export let repoCount: number;
  export let fileCount: number;
  export let needed: number;
  export let backupDestination: string;
  export let isDriveConnected: boolean;
  export let isBackingUp: boolean;
  export let isScanning: boolean;
  export let hasBackupSources: boolean;
  export let isCheckingBackup: boolean;
  export let isCheckingStatus: boolean;
  export let onScanLocal: () => void;
  export let onBackupAll: () => void;
  export let onOpenSettings: () => void;
  export let onOpenExplorer: (path: string) => void;
  export let onAddFolder: () => void;
  export let onAddFile: () => void;
  export let onNavigate: (view: LibraryView) => void;

  const titles = { all: 'バックアップの概要', git: 'Git リポジトリ', custom: 'ファイル・フォルダ', needed: '要バックアップ' };
  const today = new Intl.DateTimeFormat('ja-JP', {year:'numeric', month:'long', day:'numeric', weekday:'short'}).format(new Date());
  $: driveStatus = !backupDestination ? '未設定' : isDriveConnected ? '接続中' : '未接続';
</script>

<header>
  <div class="topbar">
    <div class="crumb"><PanelLeft size={15}/><span>ワークスペース</span><i>/</i><b>{active === 'all' ? '概要' : titles[active]}</b></div>
    <label class="search"><Search size={15}/><input type="search" aria-label="バックアップ対象を検索" placeholder="対象を検索" bind:value={searchQuery}/>{#if searchQuery}<button class="btn-icon" title="検索をクリア" on:click={() => searchQuery = ''}><X size={13}/></button>{/if}</label>
  </div>
  <div class="heading">
    <div><p class="date"><CalendarDays size={13}/>{today}</p><h1>{titles[active]}</h1></div>
    <button class="btn btn-primary run" disabled={isScanning || isBackingUp || !hasBackupSources} on:click={onBackupAll}
      title="最新の変更を確認し、必要な対象をバックアップ">
      <Play size={15}/>{isBackingUp ? 'バックアップ中' : isCheckingBackup ? '変更を確認中' : '一括バックアップ'}
    </button>
  </div>
  {#if active === 'all'}
    <div class="summary">
      <div class="destination">
        <div class="drive-art" aria-hidden="true"><div class="disc low"></div><div class="disc high"></div></div>
        <div class="destination-content">
          <span class="tile-label"><HardDrive size={16}/>バックアップ先</span>
          <strong class="drive-name" title={backupDestination}>{backupDestination || '保存先を設定'}</strong>
          <button class="drive-link" on:click={() => backupDestination && isDriveConnected ? onOpenExplorer(backupDestination) : onOpenSettings()}>
            {backupDestination && isDriveConnected ? 'フォルダを開く' : '設定を開く'}<ArrowUpRight size={14}/>
          </button>
        </div>
        <span class="status" class:online={backupDestination && isDriveConnected}><i></i>{driveStatus}</span>
      </div>
      <div class="metric">
        <span class="tile-label"><span class="metric-icon lilac"><Layers3 size={17}/></span>登録済みの対象</span>
        <strong>{repoCount + fileCount}<small>件</small></strong>
        <span class="detail">Git {repoCount} <i>·</i> ファイル・フォルダ {fileCount}</span>
      </div>
      <button class="metric filter-metric" on:click={() => onNavigate('needed')}>
        <span class="tile-label"><span class="metric-icon amber"><CircleArrowUp size={17}/></span>要バックアップ</span>
        <strong>{needed}<small>件</small></strong>
        <span class="detail">対象を確認 <ArrowRight size={13}/></span>
      </button>
    </div>
  {/if}
  <div class="quick-actions" aria-label="対象を追加">
    <button on:click={onScanLocal} disabled={isScanning || isBackingUp}><span class="quick-icon mint"><FolderSearch size={17}/></span>{isCheckingStatus ? '保存先を照合中' : isScanning ? 'スキャン中' : 'ローカルをスキャン'}<ArrowUpRight size={14} class="arrow"/></button>
    <button on:click={onAddFolder}><span class="quick-icon gold"><FolderPlus size={17}/></span>フォルダを追加<ArrowUpRight size={14} class="arrow"/></button>
    <button on:click={onAddFile}><span class="quick-icon blue"><FilePlus2 size={17}/></span>ファイルを追加<ArrowUpRight size={14} class="arrow"/></button>
  </div>
</header>

<style>
  .topbar, .crumb, .search, .heading, .date, .tile-label, .drive-link, .detail, .status, .quick-actions button {
    display: flex;
    align-items: center;
  }

  .topbar {
    justify-content: space-between;
    gap: 14px;
    padding-bottom: 17px;
    border-bottom: 1px solid var(--border-color);
  }

  .crumb {
    gap: 10px;
    color: var(--text-dim);
    font-size: 12px;
  }

  .crumb b {
    color: var(--text-muted);
    font-weight: 550;
  }

  .crumb i, .detail i {
    font-style: normal;
    color: var(--border-hover);
  }

  .search {
    background: var(--bg-surface);
    border: 1px solid var(--border-color);
    border-radius: 8px;
    gap: 8px;
    color: var(--text-dim);
    padding: 0 10px;
    width: clamp(140px, 23vw, 255px);
    height: 34px;
  }

  .search:focus-within {
    border-color: var(--lavender);
  }

  .search input {
    font: inherit;
    font-size: 12px;
    width: 100%;
    min-width: 0;
    border: 0;
    outline: none;
    color: var(--text-main);
    background: transparent;
  }

  .search input::-webkit-search-cancel-button {
    display: none;
  }

  .heading {
    justify-content: space-between;
    gap: 12px;
    padding: 29px 0 21px;
  }

  .date {
    gap: 7px;
    font-size: 12px;
    color: var(--text-muted);
    margin-bottom: 7px;
  }

  h1 {
    font-size: clamp(24px, 2.65vw, 37px);
    line-height: 1.3;
    font-weight: 660;
    letter-spacing: -.045em;
  }

  .run {
    min-height: 38px;
  }

  .summary {
    display: grid;
    grid-template-columns: minmax(0, 1.6fr) repeat(2, minmax(0, 1fr));
    gap: 13px;
  }

  .destination, .metric {
    position: relative;
    min-width: 0;
    overflow: hidden;
    min-height: 146px;
    border: 1px solid var(--border-color);
    border-radius: 15px;
    padding: 20px;
    background: var(--bg-surface);
  }

  .destination {
    background: linear-gradient(108deg, #373044, #2c2839 65%, #383044);
    border-color: #53445f;
    isolation: isolate;
    display: flex;
    align-items: center;
  }

  .destination::after {
    content: '';
    position: absolute;
    z-index: -1;
    inset: 0;
    background: repeating-radial-gradient(ellipse at 105% 128%, transparent 0 15px, #ceafff14 16px, transparent 17px 26px);
    mask-image: linear-gradient(100deg, transparent 2%, black 87%);
  }

  .destination-content {
    display: grid;
    gap: 12px;
    min-width: 0;
    max-width: calc(100% - 78px);
  }

  .tile-label {
    gap: 9px;
    color: var(--text-muted);
    font-size: 12px;
    font-weight: 600;
  }

  .destination .tile-label {
    color: #ddd0ed;
  }

  .drive-name {
    font-size: clamp(16px, 1.7vw, 24px);
    letter-spacing: -.025em;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .drive-link {
    gap: 4px;
    justify-self: start;
    color: #dcc7fb;
    background: none;
    border: 0;
    font: inherit;
    font-size: 12px;
    font-weight: 600;
    cursor: pointer;
  }

  .drive-link:hover {
    text-decoration: underline;
  }

  .status {
    position: absolute;
    top: 12px;
    right: 13px;
    background: #24212bbc;
    color: #ddd6e9;
    border: 1px solid #ffffff18;
    border-radius: 99px;
    padding: 2px 7px;
    font-size: 10px;
    gap: 5px;
  }

  .status i {
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: #b0a6bd;
  }

  .status.online i {
    background: var(--accent-green);
  }

  .drive-art {
    position: absolute;
    right: 10%;
    bottom: 19%;
    width: 65px;
    height: 57px;
    transform: rotate(-7deg);
    z-index: -1;
  }

  .disc {
    position: absolute;
    left: 0;
    bottom: 0;
    width: 68px;
    height: 40px;
    border: 1px solid #a28db9;
    border-radius: 8px;
    transform: skewY(-14deg);
    background: linear-gradient(165deg, #9680af 0%, #817092 47%, #716280 49%, #554860 50%);
    box-shadow: inset 0 -5px 0 #52435e, 0 5px 8px #20182655;
  }

  .disc::after {
    content: '';
    position: absolute;
    bottom: 6px;
    right: 7px;
    width: 7px;
    height: 2px;
    border-radius: 2px;
    background: #d6c4f2;
  }

  .disc.low {
    filter: brightness(.75);
  }

  .disc.high {
    bottom: 14px;
  }

  .metric {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    justify-content: space-between;
    gap: 8px;
    font: inherit;
    color: inherit;
    text-align: left;
  }

  .metric-icon, .quick-icon {
    display: inline-grid;
    place-items: center;
    height: 30px;
    width: 30px;
    border-radius: 9px;
    flex-shrink: 0;
  }

  .lilac {
    color: #c4a7ed;
    background: #38303f;
  }

  .amber, .gold {
    color: #e9ba81;
    background: #393027;
  }

  .mint {
    color: #8ecdb9;
    background: #263831;
  }

  .blue {
    color: #9dbce5;
    background: #293343;
  }

  .metric strong {
    font-size: 32px;
    letter-spacing: -.05em;
    line-height: 1;
    font-variant-numeric: tabular-nums;
  }

  .metric small {
    color: var(--text-dim);
    font-size: 12px;
    font-weight: 500;
    margin-left: 6px;
  }

  .detail {
    gap: 6px;
    flex-wrap: wrap;
    font-size: 11px;
    color: var(--text-muted);
  }

  .filter-metric, .quick-actions button {
    cursor: pointer;
  }

  .filter-metric:hover, .quick-actions button:hover {
    border-color: var(--border-hover);
    background: var(--bg-surface-elevated);
  }

  .quick-actions {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 12px;
    margin-top: 15px;
  }

  .quick-actions button {
    min-width: 0;
    gap: 10px;
    padding: 10px 13px;
    border: 1px solid var(--border-color);
    border-radius: 11px;
    background: var(--bg-surface);
    color: var(--text-main);
    font: inherit;
    font-size: 13px;
    font-weight: 550;
    text-align: left;
  }

  .quick-actions :global(.arrow) {
    margin-left: auto;
    color: var(--text-dim);
    flex-shrink: 0;
  }

  @media (max-width: 1080px) {
    .destination, .metric {
      padding: 16px;
    }

    .drive-art {
      right: 6%;
      transform: scale(.78) rotate(-7deg);
      transform-origin: right bottom;
    }
  }

  @media (max-width: 720px) {
    .summary {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }

    .destination {
      grid-column: 1/-1;
      min-height: 112px;
    }

    .metric {
      min-height: 111px;
    }

    .quick-actions button {
      flex-wrap: wrap;
      gap: 5px;
    }

    .quick-actions :global(.arrow) {
      display: none;
    }

    .crumb span, .crumb i {
      display: none;
    }
  }

  @media (max-width: 520px) {
    .heading {
      align-items: start;
      flex-direction: column;
    }

    .quick-actions {
      gap: 5px;
    }

    .quick-actions button {
      justify-content: center;
      font-size: 11px;
      padding: 7px;
    }

    .search {
      width: 135px;
    }
  }
</style>

