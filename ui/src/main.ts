import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import './style.css';
import { isEnglish, localizeDom, setLanguage, translate } from './i18n';
import { version as appVersion } from '../package.json';

type PairingStage = 'offering' | 'waiting' | 'approval' | 'failed';
interface DeviceView { name: string; id: string; fingerprint: string }
interface PeerView { id: string; name: string; fingerprint: string; addresses: string[]; enabled: boolean; online: boolean }
interface NearbyView { fullname: string; name: string; endpoints: string[]; compatible: boolean }
interface PairingView { stage: PairingStage; code: string | null; addresses: string[]; expiresInSecs: number; request: { name: string; fingerprint: string; address: string } | null; message: string | null }
interface ActivityView { summary: string; detail: string | null; success: boolean; atMs: number }
interface NetworkCheckItem { id: string; label: string; status: 'ok' | 'info' | 'warn' | 'error'; detail: string }
interface NetworkCheckView { status: 'checking' | 'ready' | 'attention'; summary: string; items: NetworkCheckItem[]; checkedAtMs: number | null; canOpenSettings: boolean }
interface TransferView { id: string; peerId: string; peerName: string; direction: 'send' | 'receive'; phase: 'preparing' | 'transferring' | 'finalizing'; bytesTotal: number; bytesDone: number; filesTotal: number; filesDone: number }
interface ProgressSummary { percent: number | null; bytesDone: number; bytesTotal: number; activeCount: number; preparing: boolean }
interface ClipboardHistoryView { id: number; kind: 'text' | 'files'; preview: string; source: string; atMs: number; isCurrent: boolean; available: boolean }
interface AppSnapshot { device: DeviceView; paused: boolean; autostart: boolean; inboxDir: string; inboxUsedBytes: number; inboxQuotaBytes: number; retentionDays: number; addresses: string[]; port: number; mdnsAvailable: boolean; peers: PeerView[]; nearby: NearbyView[]; transfers: TransferView[]; progress: ProgressSummary; pairing: PairingView | null; activity: ActivityView | null; clipboardHistory: ClipboardHistoryView[]; networkCheck: NetworkCheckView; language: string; platform: string; fatalError: string | null }
type UiCommand = { kind: string; [key: string]: unknown };

type TabId = 'devices' | 'clipboard' | 'transfers' | 'settings';
const TAB_IDS: TabId[] = ['devices', 'clipboard', 'transfers', 'settings'];
let snapshot: AppSnapshot | null = null;
const ui: { pairingOpen: boolean; address: string; code: string; error: string; quotaValue: string; inboxDir: string; networkDetailsOpen: boolean; activeTab: TabId } = { pairingOpen: false, address: '', code: '', error: '', quotaValue: '', inboxDir: '', networkDetailsOpen: false, activeTab: 'devices' };

function esc(value: unknown): string {
  return String(value ?? '').replace(/[&<>"']/g, (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[ch] as string));
}
function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${(bytes / 1024).toFixed(1)} KiB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(1)} MiB`;
  return `${(bytes / 1024 ** 3).toFixed(2)} GiB`;
}
function percentText(value: number | null): string { return value === null ? '准备中' : `${value}%`; }
function transferPercent(t: TransferView): number | null {
  if (t.phase === 'preparing') return null;
  if (t.bytesTotal === 0) return t.phase === 'finalizing' ? 99 : 0;
  return Math.min(99, Math.floor((t.bytesDone * 100) / t.bytesTotal));
}
function icon(name: string, size = 20): string {
  const paths: Record<string, string> = {
    shield: '<path d="M12 3 5 6v5c0 4.5 2.8 8.3 7 10 4.2-1.7 7-5.5 7-10V6l-7-3Z"/><path d="m9 12 2 2 4-5"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    pause: '<path d="M9 5v14M15 5v14"/>',
    play: '<path d="m8 5 11 7-11 7V5Z"/>',
    arrowUp: '<path d="M12 19V5M6 11l6-6 6 6"/>',
    arrowDown: '<path d="M12 5v14M6 13l6 6 6-6"/>',
    folder: '<path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z"/>',
    laptop: '<rect x="4" y="5" width="16" height="11" rx="2"/><path d="M2 19h20"/>',
    check: '<path d="m5 12 4 4L19 6"/>',
    clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
    copy: '<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/>',
    x: '<path d="m6 6 12 12M18 6 6 18"/>',
    gear: '<circle cx="12" cy="12" r="3"/><path d="M19 12a7 7 0 0 0-.1-1l2-1.5-2-3.4-2.4 1a7 7 0 0 0-1.7-1L14.5 3h-5l-.3 2.6a7 7 0 0 0-1.7 1l-2.4-1-2 3.4L5 11a7 7 0 0 0 0 2l-2 1.5 2 3.4 2.4-1a7 7 0 0 0 1.7 1l.3 2.6h5l.3-2.6a7 7 0 0 0 1.7-1l2.4 1 2-3.4-2-1.5a7 7 0 0 0 .1-1Z"/>',
    transfer: '<path d="M7 7h11l-3-3M17 17H6l3 3M18 7l-3-3M6 17l3 3"/>',
    trash: '<path d="M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13M10 11v6M14 11v6"/>',
  };
  return `<svg class="icon" width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths[name] ?? ''}</svg>`;
}

function statusInfo(s: AppSnapshot): { label: string; tone: string } {
  if (s.paused) return { label: '已暂停', tone: 'warn' };
  if (s.progress.activeCount > 0) return { label: s.progress.percent === null ? '正在准备文件' : `文件传输 ${s.progress.percent}%`, tone: 'busy' };
  const online = s.peers.filter((p) => p.online && p.enabled).length;
  if (online > 0) return { label: `已连接 ${online} 台设备`, tone: 'ok' };
  if (s.peers.length > 0) return { label: '等待设备上线', tone: 'idle' };
  return { label: '尚未配对', tone: 'idle' };
}

async function sendCommand(command: UiCommand): Promise<void> {
  ui.error = '';
  try {
    await invoke('runtime_command', { command });
  } catch (error) {
    ui.error = typeof error === 'string' ? error : String(error);
    render();
  }
}

function snapshotMarkup(s: AppSnapshot): string {
  const status = statusInfo(s);
  const onlinePeers = s.peers.filter((p) => p.online && p.enabled).length;
  const isAndroid = s.platform === 'android';
  const peerMarkup = s.peers.length === 0
    ? `<div class="empty-state"><div class="empty-orb">${icon('laptop', 28)}</div><h3>还没有配对设备</h3><p>在另一台 Mac 或 Windows 上安装 LanClip，然后输入一次性配对码。文本和文件只在这两台设备之间直接传输。</p><button class="btn btn-primary" data-action="show-add">${icon('plus', 17)} 添加第一台设备</button></div>`
    : s.peers.map((peer) => `
      <article class="peer-row ${peer.online ? 'is-online' : ''} ${peer.enabled ? '' : 'is-disabled'}">
        <div class="peer-avatar">${esc(peer.name.slice(0, 1).toUpperCase() || 'L')}<span class="presence ${peer.online ? 'online' : ''}"></span></div>
        <div class="peer-info">
          <div class="peer-title"><strong>${esc(peer.name)}</strong><span class="mini-pill ${peer.online ? 'ok' : ''} ${peer.enabled ? '' : 'muted'}">${peer.enabled ? (peer.online ? '在线' : '离线') : '已停用'}</span></div>
          <div class="peer-meta">指纹 ${esc(peer.fingerprint)}${peer.addresses[0] ? ` · ${esc(peer.addresses[0])}` : ''}</div>
        </div>
        <div class="peer-actions">
          ${peer.online && peer.enabled ? `<button class="btn btn-small" data-action="send-peer" data-peer="${esc(peer.id)}">${icon('arrowUp', 15)} 发送当前</button>` + (isAndroid ? `<button class="btn btn-small btn-soft" data-action="send-files" data-peer="${esc(peer.id)}">${icon('folder', 15)} 发送文件</button>` : '') : ''}
          <button class="switch ${peer.enabled ? 'on' : ''}" role="switch" aria-label="允许与 ${esc(peer.name)} 同步" aria-checked="${peer.enabled}" data-action="toggle-peer" data-peer="${esc(peer.id)}" data-enabled="${peer.enabled}"><span></span></button>
          <button class="btn btn-small btn-quiet" data-action="unpair" data-peer="${esc(peer.id)}">解除</button>
        </div>
      </article>`).join('');

  const transferMarkup = s.transfers.length === 0
    ? `<div class="quiet-state"><div class="quiet-icon">${icon('arrowUp', 22)}${icon('arrowDown', 22)}</div><div><strong>传输是即时的</strong><p>发送文件时，这里和系统托盘会显示经过校验的传输进度。最近的剪贴板条目只保存在“剪贴板”页，退出应用后清空。</p></div></div>`
    : s.transfers.map((t) => {
      const pct = transferPercent(t);
      const direction = t.direction === 'send' ? '发送到' : '接收自';
      return `<article class="transfer-row">
        <div class="transfer-head"><div class="transfer-name"><span class="direction-dot ${t.direction}">${icon(t.direction === 'send' ? 'arrowUp' : 'arrowDown', 14)}</span><strong>${t.phase === 'preparing' ? '准备' : t.phase === 'finalizing' ? '正在完成' : '正在'}${direction} ${esc(t.peerName)}</strong></div><span class="transfer-percent">${pct === null ? '准备中' : `${pct}%`}</span></div>
        <div class="progress-track"><div class="progress-fill ${pct === null ? 'indeterminate' : ''}" style="width:${pct === null ? 35 : Math.max(2, pct)}%"></div></div>
        <div class="transfer-foot"><span>${formatBytes(t.bytesDone)} / ${formatBytes(t.bytesTotal)}</span><span>${t.filesDone} / ${t.filesTotal} 个文件</span><button class="btn btn-small btn-quiet" data-action="cancel-transfer" data-transfer="${esc(t.id)}">取消</button></div>
      </article>`;
    }).join('');

  const activity = s.activity;
  const activityMarkup = activity
    ? `<div class="activity ${activity.success ? 'ok' : 'fail'}"><span class="activity-icon">${icon(activity.success ? 'check' : 'x', 15)}</span><div><strong>${esc(activity.summary)}</strong>${activity.detail ? `<p>${esc(activity.detail)}</p>` : ''}</div><time>${new Date(activity.atMs).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })}</time></div>`
    : '';

  const network = s.networkCheck;
  const networkIcon = network.status === 'checking' ? 'clock' : network.status === 'ready' ? 'check' : 'gear';
  const networkItems = network.items.length > 0
    ? `<div class="network-items">${network.items.map((item) => `<div class="network-item network-item-${item.status}"><span class="network-dot" aria-hidden="true"></span><div><span class="network-label">${esc(item.label)}</span><p>${esc(item.detail)}</p></div></div>`).join('')}</div>`
    : `<p class="network-checking">正在检查局域网接口、监听端口、自动发现和系统权限…</p>`;
  const networkChips = network.items.length > 0
    ? `<div class="network-chips">${network.items.map((item) => `<span class="network-chip network-chip-${item.status}" title="${esc(item.detail)}"><i aria-hidden="true"></i>${esc(item.label)}</span>`).join('')}</div>`
    : '';
  const canToggleDetails = network.items.length > 0 && network.status !== 'attention';
  const showNetworkDetails = network.status === 'attention' || ui.networkDetailsOpen;
  const networkNote = isAndroid ? 'Android 不需要本地网络权限提示；如已在系统设置中拒绝通知权限，请到系统设置中开启。' : (showNetworkDetails || network.status === 'checking' ? '启动时已自动发起所需的本地网络 / 防火墙授权。若曾拒绝，系统不会自动替你重新允许，请点“打开网络设置”手动开启。' : '启动时已自动触发系统授权提示；曾拒绝的权限需从系统设置重新开启。');
  const networkMarkup = `<section class="network-card network-${network.status}" aria-label="网络环境自检">
    <div class="network-head">
      <div class="network-title"><span class="network-icon">${network.status === 'checking' ? '<span class="spinner"></span>' : icon(networkIcon, 18)}</span><div><div class="eyebrow">启动自检</div><strong>${esc(network.summary)}</strong></div></div>
      <div class="network-actions">${canToggleDetails ? `<button class="btn btn-small btn-soft" data-action="toggle-network-details">${ui.networkDetailsOpen ? '收起详情' : '查看详情'}</button>` : ''}<button class="btn btn-small btn-soft" data-action="recheck-network">重新检查</button>${network.canOpenSettings ? '<button class="btn btn-small btn-quiet" data-action="open-network-settings">打开网络设置</button>' : ''}</div>
    </div>
    ${network.items.length === 0 ? networkItems : showNetworkDetails ? networkItems : networkChips}
    <div class="network-note">${networkNote}</div>
  </section>`;

  const inboxPercent = s.inboxQuotaBytes > 0 ? Math.min(100, Math.round((s.inboxUsedBytes / s.inboxQuotaBytes) * 100)) : 0;
  const retentionChoices = [1, 3, 7, 14, 30, 0]
    .concat([s.retentionDays])
    .filter((value, index, all) => all.indexOf(value) === index)
    .sort((a, b) => (a === 0 ? 1 : b === 0 ? -1 : a - b))
    .map((days) => `<option value="${days}" ${days === s.retentionDays ? 'selected' : ''}>${days === 0 ? '仅按配额' : `保留 ${days} 天`}</option>`)
    .join('');

  const activeTab = ui.activeTab;

  const deviceTabMarkup = `
    <div class="tab-panel" id="panel-devices" role="tabpanel" aria-label="设备">
      <section class="hero-card">
        <div class="hero-main">
          <div class="eyebrow">这台设备</div>
          <h1>${esc(s.device.name)}</h1>
          <p class="hero-desc">配对后，复制的纯文本和文件会直接出现在另一台在线设备上。没有账号，也不经过云端。</p>
          <div class="device-meta"><span class="mono">ID ${esc(s.device.id.slice(0, 8))}…${esc(s.device.id.slice(-4))}</span><span>指纹 ${esc(s.device.fingerprint)}</span></div>
          <div class="address-line"><span>本机地址</span>${s.addresses.length > 0 ? s.addresses.map((address) => `<code>${esc(address)}</code>`).join('') : '<span class="muted">未检测到局域网地址</span>'}</div>
        </div>
        <div class="status-tile tone-${status.tone}">
          <div class="status-head"><span class="status-dot"></span>${esc(status.label)}</div>
          ${s.progress.activeCount > 0 ? `<div class="tile-progress"><div class="progress-track light"><div class="progress-fill ${s.progress.percent === null ? 'indeterminate' : ''}" style="width:${s.progress.percent === null ? 35 : Math.max(2, s.progress.percent)}%"></div></div><div class="tile-meta">${formatBytes(s.progress.bytesDone)} / ${formatBytes(s.progress.bytesTotal)} · ${s.progress.activeCount} 个传输</div></div>` : ''}
          <div class="status-foot">${s.paused ? '<span>已暂停自动收发</span>' : onlinePeers > 0 ? `<span>${onlinePeers} 台在线，自动同步已开启</span>` : s.peers.length > 0 ? '<span>对方上线后会自动连接</span>' : '<span>配对后即可开始</span>'}</div>
        </div>
      </section>
      <div class="devices-workspace">
        <section class="card device-list-card">
          <div class="card-head"><div><div class="eyebrow">信任设备</div><h2>已配对设备</h2></div><span class="count-badge">${s.peers.length}</span></div>
          <div class="peer-list">${peerMarkup}</div>
        </section>
        ${networkMarkup}
      </div>
    </div>`;

  const clipboardTabMarkup = `
    <div class="tab-panel" id="panel-clipboard" role="tabpanel" aria-label="剪贴板">
      <div class="page-heading">
        <div><div class="eyebrow">本次运行</div><h1>剪贴板</h1><p>最近复制和收到的文本、文件会收集在这里。最多保留 50 条，退出应用后清空；点“复制”会像重新复制一样同步给在线设备。</p><p class="android-hint android-only">Android 仅在 LanClip 位于前台并拥有输入焦点时读取其他 App 的新复制内容；后台仍可接收已配对设备的内容。</p></div>
      </div>
      <section class="card clipboard-card">
        <div class="card-head"><div><div class="eyebrow">最近记录</div><h2>剪贴板列表</h2></div><div class="clipboard-card-actions"><span class="count-badge">${s.clipboardHistory.length}</span><button class="btn btn-small btn-quiet" data-action="clear-clipboard-history" ${s.clipboardHistory.length === 0 ? 'disabled' : ''}>${icon('trash', 14)} 清空列表</button></div></div>
        ${s.clipboardHistory.length === 0 ? `<div class="empty-state clipboard-empty"><div class="empty-orb">${icon('copy', 28)}</div><h3>还没有剪贴板记录</h3><p>复制纯文本或文件后，会出现在这里。敏感或临时内容不会记录。</p></div>` : `<div class="clipboard-list">${s.clipboardHistory.map((item) => {
          const fromLocal = item.source === '本机';
          return `<article class="clipboard-row ${item.isCurrent ? 'is-current' : ''} ${item.available ? '' : 'is-missing'}">
            <div class="clipboard-kind clipboard-kind-${item.kind}">${icon(item.kind === 'text' ? 'copy' : 'folder', 18)}</div>
            <div class="clipboard-body">
              <div class="clipboard-preview">${esc(item.preview)}</div>
              <div class="clipboard-meta"><span>${item.kind === 'text' ? '文本' : '文件'}</span><span>${fromLocal ? '本机' : `来自 ${esc(item.source)}`}</span><span>${new Date(item.atMs).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })}</span>${item.isCurrent ? '<span class="current-pill">当前</span>' : ''}${item.available ? '' : '<span class="missing-pill">文件已不可用</span>'}</div>
            </div>
            <button class="btn btn-small btn-soft" data-action="use-clipboard-entry" data-id="${item.id}" ${item.available ? '' : 'disabled'}>${icon('copy', 14)} 复制</button>
          </article>`;
        }).join('')}</div>`}
      </section>
    </div>`;

  const transferTabMarkup = `
    <div class="tab-panel" id="panel-transfers" role="tabpanel" aria-label="传输">
      <div class="page-heading">
        <div><div class="eyebrow">文件与进度</div><h1>传输</h1><p>文件只发送给当前在线的已配对设备。失败、取消或被新复制取代时会丢弃，不续传，也不自动重试。</p></div>
        <div class="page-stat"><span class="page-stat-number">${s.progress.activeCount > 0 ? (s.progress.percent === null ? '准备中' : `${s.progress.percent}%`) : '空闲'}</span><span>${s.progress.activeCount > 0 ? `${formatBytes(s.progress.bytesDone)} / ${formatBytes(s.progress.bytesTotal)}` : '没有正在进行的传输'}</span></div>
      </div>
      <div class="transfers-layout">
        <section class="card">
          <div class="card-head"><div><div class="eyebrow">实时进度</div><h2>当前传输</h2></div>${s.progress.activeCount > 0 ? `<span class="count-badge accent">${s.progress.activeCount}</span>` : ''}</div>
          <div class="transfer-list">${transferMarkup}</div>
          ${activityMarkup}
          <p class="transfer-policy-note">${icon('shield', 15)} 传输失败、取消或断线会清理半成品并丢弃，不续传，也不会在重连后重发。</p>
        </section>
        <aside class="card inbox-side-card">
          <div class="card-head"><div><div class="eyebrow">接收文件</div><h2>收件箱</h2></div><button class="btn btn-small btn-soft desktop-only" data-action="open-inbox">${icon('folder', 15)} 打开</button></div>
          <div class="inbox-side-usage"><strong>${formatBytes(s.inboxUsedBytes)}</strong><span>已用 / ${formatBytes(s.inboxQuotaBytes)}</span></div>
          <div class="usage-track" role="img" aria-label="收件箱已用 ${inboxPercent}%"><div class="usage-fill ${inboxPercent >= 85 ? 'is-high' : ''}" style="width:${inboxPercent}%"></div></div>
          <p class="settings-help">${s.retentionDays === 0 ? '按天清理已关闭，仍会按配额清理。' : `默认保留 ${s.retentionDays} 天。`} 到期或用掉配额 90% 时，会自动删除最旧且未被当前剪贴板引用的批次；正在发送的源文件不会删除。</p>
          <div class="inbox-side-path" title="${esc(s.inboxDir)}">${esc(s.inboxDir)}</div>
        </aside>
      </div>
    </div>`;

  const settingsTabMarkup = `
    <div class="tab-panel" id="panel-settings" role="tabpanel" aria-label="设置">
      <div class="page-heading"><div><div class="eyebrow">本机选项</div><h1>设置</h1><p>调整接收文件的位置、配额和自动清理规则，以及登录时的启动行为。</p></div></div>
      <section class="card settings-card">
        <div class="card-head"><div><div class="eyebrow">本机</div><h2>收件箱与本机</h2></div><button class="btn btn-small btn-soft desktop-only" data-action="open-inbox">${icon('folder', 15)} 打开收件箱</button></div>
        <div class="settings-layout">
          <div class="settings-panel inbox-panel">
            <div class="panel-heading"><div><h3>接收文件</h3><p class="panel-sub">其他设备发来的文件会保存在这里</p></div><span class="usage-figure"><strong>${formatBytes(s.inboxUsedBytes)}</strong> / ${formatBytes(s.inboxQuotaBytes)}</span></div>
            <div class="usage-track" role="img" aria-label="收件箱已用 ${inboxPercent}%"><div class="usage-fill ${inboxPercent >= 85 ? 'is-high' : ''}" style="width:${inboxPercent}%"></div></div>
            <div class="field-block desktop-only"><label for="inbox-path">保存位置</label><div class="inline-control inbox-control"><input id="inbox-path" data-field="inboxDir" value="${esc(ui.inboxDir || s.inboxDir)}" aria-label="收件箱路径" spellcheck="false" /><button class="btn btn-small btn-soft" data-action="choose-inbox">选择…</button><button class="btn btn-small" data-action="set-inbox">应用</button></div></div>
            <div class="settings-fields">
              <div class="field"><label for="quota-gb">收件箱配额 (GiB)</label><div class="inline-control"><input id="quota-gb" data-field="quotaValue" type="number" min="0.25" max="10240" step="1" value="${ui.quotaValue || Math.round(s.inboxQuotaBytes / 1024 ** 3)}" /><button class="btn btn-small" data-action="set-quota">应用</button></div></div>
              <div class="field"><label for="retention-days">旧文件保留</label><select id="retention-days" aria-label="已接收文件保留天数">${retentionChoices}</select></div>
            </div>
            <p class="settings-help">${s.retentionDays === 0 ? '已关闭按天清理，但仍按配额清理。' : `接收批次默认保留 ${s.retentionDays} 天。`}到期，或用掉配额 90% 时，自动删除最旧且未被当前剪贴板引用的批次直到约 80%；正在发送的源文件不会删除。手动删除或更换保存位置后，旧剪贴板引用会失效。</p>
          </div>
          <div class="settings-panel general-panel">
            <h3>偏好设置</h3>
            <div class="setting-row"><div><strong>界面语言</strong><p>切换界面和托盘语言，立即生效。</p></div><select id="language-select" class="language-select" aria-label="界面语言"><option value="zh" ${s.language !== 'en' ? 'selected' : ''}>简体中文</option><option value="en" ${s.language === 'en' ? 'selected' : ''}>English</option></select></div>
            <div class="settings-divider"></div>
            <div class="setting-row desktop-only"><div><strong>登录时自动启动</strong><p>启动后留在系统托盘，不主动弹出窗口。</p></div><button class="switch ${s.autostart ? 'on' : ''}" role="switch" aria-label="登录时自动启动" aria-checked="${s.autostart}" data-action="toggle-autostart"><span></span></button></div>
            <div class="settings-divider"></div>
            <p class="settings-help small desktop-only">关闭窗口只会隐藏到托盘。点击 macOS Dock 图标、托盘菜单中的“打开 LanClip”，或重新启动应用，都可以恢复窗口。</p>
            <p class="settings-help small android-only">Android 由前台服务与通知保持后台同步；系统或厂商可能限制长时间后台运行。仅在 LanClip 位于前台并拥有输入焦点时读取其他 App 的新复制内容。</p>
            <div class="about-row"><span>LanClip ${appVersion}</span><span>局域网直连 · 无云同步</span></div>
          </div>
        </div>
      </section>
    </div>`;

  const footerBlock = `      <footer class="footnote">${icon('shield', 15)} 传输使用双方配对的密钥加密。暂停会立即取消正在进行的文件传输。</footer>`;

  return `
    <div class="app-header">
      <header class="topbar">
        <div class="brand"><div class="brand-mark">${icon('copy', 22)}</div><div><div class="brand-name">LanClip</div><div class="brand-sub">局域网剪贴板</div></div></div>
        <div class="top-actions">
          ${activeTab !== 'devices' ? `<span class="sync-chip tone-${status.tone}"><span class="status-dot"></span>${esc(status.label)}</span>` : ''}
          <button class="btn ${s.paused ? 'btn-primary' : 'btn-soft'}" data-action="toggle-pause">${icon(s.paused ? 'play' : 'pause', 16)} ${s.paused ? '继续同步' : '暂停同步'}</button>
        </div>
      </header>
      <div class="tabbar">
        <div class="tabs" role="tablist" aria-label="主导航">
          <button class="tab ${activeTab === 'devices' ? 'active' : ''}" id="tab-devices" role="tab" aria-controls="panel-devices" aria-selected="${activeTab === 'devices'}" tabindex="${activeTab === 'devices' ? 0 : -1}" data-action="switch-tab" data-tab="devices">${icon('laptop', 16)} 设备${s.peers.length > 0 ? `<span class="tab-count">${s.peers.length}</span>` : ''}</button>
          <button class="tab ${activeTab === 'clipboard' ? 'active' : ''}" id="tab-clipboard" role="tab" aria-controls="panel-clipboard" aria-selected="${activeTab === 'clipboard'}" tabindex="${activeTab === 'clipboard' ? 0 : -1}" data-action="switch-tab" data-tab="clipboard">${icon('copy', 16)} 剪贴板${s.clipboardHistory.length > 0 ? `<span class="tab-count">${s.clipboardHistory.length}</span>` : ''}</button>
          <button class="tab ${activeTab === 'transfers' ? 'active' : ''}" id="tab-transfers" role="tab" aria-controls="panel-transfers" aria-selected="${activeTab === 'transfers'}" tabindex="${activeTab === 'transfers' ? 0 : -1}" data-action="switch-tab" data-tab="transfers">${icon('transfer', 16)} 传输${s.progress.activeCount > 0 ? `<span class="tab-count accent">${s.progress.activeCount}</span>` : ''}</button>
          <button class="tab ${activeTab === 'settings' ? 'active' : ''}" id="tab-settings" role="tab" aria-controls="panel-settings" aria-selected="${activeTab === 'settings'}" tabindex="${activeTab === 'settings' ? 0 : -1}" data-action="switch-tab" data-tab="settings">${icon('gear', 16)} 设置</button>
        </div>
        <button class="btn btn-primary tab-add" data-action="show-add">${icon('plus', 17)} 添加设备</button>
      </div>
    </div>
    <main class="tab-content">
      ${ui.error ? `<div class="error-banner" role="alert"><span>${esc(ui.error)}</span><button data-action="dismiss-error" aria-label="关闭提示">${icon('x', 16)}</button></div>` : ''}
      ${activeTab === 'devices' ? deviceTabMarkup : activeTab === 'clipboard' ? clipboardTabMarkup : activeTab === 'transfers' ? transferTabMarkup : settingsTabMarkup}
      ${footerBlock}
    </main>
  `;
}

function nearbyMarkup(s: AppSnapshot): string {
  const items = s.nearby.filter((item) => item.compatible);
  if (items.length === 0) return `<p class="hint">没有发现附近设备。确认两台设备在同一局域网，并允许 LanClip 访问本地网络；也可以手动输入上方显示的地址。</p>`;
  return items.map((item) => `<button class="nearby-item" data-action="use-nearby" data-endpoint="${esc(item.endpoints[0] ?? '')}"><span class="nearby-icon">${icon('laptop', 18)}</span><span class="nearby-text"><strong>${esc(item.name)}</strong><small>${item.endpoints.map(esc).join(' · ') || '没有可用地址'}</small></span><span class="use-label">使用</span></button>`).join('');
}

function modalMarkup(s: AppSnapshot): string {
  const pairing = s.pairing;
  let inner = '';
  if (pairing) {
    if (pairing.stage === 'offering') {
      inner = `<div class="modal-icon">${icon('shield', 26)}</div><h2>在另一台设备输入配对码</h2><p class="modal-lead">打开另一台设备的 LanClip，选择“添加设备”，然后输入这组一次性配对码。配对码两分钟内有效。</p><div class="pair-code" aria-label="配对码">${esc(pairing.code)}</div><div class="countdown">${icon('clock', 14)} ${pairing.expiresInSecs} 秒后失效</div><div class="offer-addresses"><span>或手动输入本机地址</span>${pairing.addresses.map((address) => `<code>${esc(address)}</code>`).join('') || '<em>未检测到局域网地址</em>'}</div><div class="modal-actions"><button class="btn btn-soft" data-action="close-modal">取消配对</button></div>`;
    } else if (pairing.stage === 'approval' && pairing.request) {
      inner = `<div class="modal-icon">${icon('shield', 26)}</div><h2>允许这台设备配对？</h2><p class="modal-lead"><strong>${esc(pairing.request.name)}</strong> 已输入正确的配对码，请求与这台设备建立加密连接。</p><div class="request-card"><div class="request-avatar">${esc(pairing.request.name.slice(0, 1).toUpperCase())}</div><div><strong>${esc(pairing.request.name)}</strong><div class="mono">指纹 ${esc(pairing.request.fingerprint)}</div><div class="mono">${esc(pairing.request.address)}</div></div></div><p class="hint">只有在另一台设备上亲自输入了你的配对码，它才会出现在这里。${pairing.expiresInSecs} 秒后过期。</p><div class="modal-actions"><button class="btn btn-soft" data-action="respond-pairing" data-accept="false">拒绝</button><button class="btn btn-primary" data-action="respond-pairing" data-accept="true">${icon('check', 16)} 允许配对</button></div>`;
    } else if (pairing.stage === 'waiting') {
      inner = `<div class="modal-icon"><span class="spinner"></span></div><h2>等待配对完成</h2><p class="modal-lead">${esc(pairing.message ?? '等待对方确认…')}</p><div class="countdown">${icon('clock', 14)} 最多等待 ${pairing.expiresInSecs} 秒</div><div class="modal-actions"><button class="btn btn-soft" data-action="close-modal">取消</button></div>`;
    } else {
      inner = `<div class="modal-icon danger">${icon('x', 26)}</div><h2>配对未完成</h2><p class="modal-lead">${esc(pairing.message ?? '发生未知错误')}</p><div class="modal-actions"><button class="btn btn-primary" data-action="close-modal">关闭</button></div>`;
    }
  } else {
    inner = `<div class="modal-head"><div><div class="eyebrow">建立信任</div><h2>添加设备</h2></div><button class="icon-button" data-action="close-modal" aria-label="关闭">${icon('x', 20)}</button></div><p class="modal-lead">选择一种方式输入一次性配对码。配对后，两台设备会记住彼此的加密身份。</p><button class="btn btn-soft btn-block" data-action="begin-pairing">${icon('shield', 17)} 在这台设备上显示配对码</button><div class="or-line"><span>或者输入对方设备显示的配对码</span></div><div class="form-grid"><div class="field"><label for="pair-address">对方地址</label><input id="pair-address" data-field="address" value="${esc(ui.address)}" placeholder="例如 192.168.1.23:45873" autocomplete="off" spellcheck="false" /></div><div class="field code-field"><label for="pair-code">配对码</label><input id="pair-code" data-field="code" value="${esc(ui.code)}" placeholder="ABCD-EFGH" maxlength="12" autocomplete="off" spellcheck="false" /></div></div><button class="btn btn-primary btn-block" data-action="submit-pair">${icon('check', 16)} 连接并配对</button><div class="nearby-section"><div class="nearby-title"><span>附近的 LanClip 设备</span><span class="mini-pill">${s.nearby.length}</span></div>${nearbyMarkup(s)}</div><details class="help-details"><summary>连接不上？</summary><p>先确认两台设备在同一局域网。Windows 首次启动时请允许 LanClip 通过专用网络防火墙；macOS 首次使用时请允许访问本地网络。mDNS 被阻止时，在上方手动输入对方“本机地址”中显示的 IP:端口。配对码两分钟内有效，五次错误后会失效。</p></details>`;
  }
  return `<div class="modal-backdrop"><div class="modal-card" role="dialog" aria-modal="true" aria-labelledby="pair-title">${inner}</div></div>`;
}

function switchTab(tab: string): void {
  if (!TAB_IDS.includes(tab as TabId)) return;
  ui.activeTab = tab as TabId;
  render();
  window.scrollTo({ top: 0 });
  requestAnimationFrame(() => document.querySelector<HTMLElement>(`#tab-${tab}`)?.focus());
}

function render(): void {
  const app = document.getElementById('app')!;
  if (!snapshot) { app.innerHTML = `<div class="loading"><span class="spinner large"></span><p>正在打开 LanClip…</p></div>`; return; }
  const active = document.activeElement as HTMLInputElement | null;
  const activeId = active?.id && ['pair-address', 'pair-code', 'quota-gb', 'inbox-path'].includes(active.id) ? active.id : null;
  const selection = activeId && active ? [active.selectionStart, active.selectionEnd] : null;
  const modal = (ui.pairingOpen || snapshot.pairing) ? modalMarkup(snapshot) : '';
  app.innerHTML = `<div class="app-shell">${snapshotMarkup(snapshot)}${modal}</div>`;
  document.documentElement.dataset.platform = snapshot.platform;
  setLanguage(snapshot.language);
  localizeDom(app);
  document.title = `${translate(statusInfo(snapshot).label)} · LanClip`;
  if (activeId) {
    const element = document.getElementById(activeId) as HTMLInputElement | null;
    if (element) { element.focus(); if (selection && selection[0] !== null) { try { element.setSelectionRange(selection[0], selection[1] ?? selection[0]); } catch {} } }
  }
}

async function refresh(): Promise<void> {
  try { snapshot = await invoke<AppSnapshot>('get_state'); render(); }
  catch (error) { const app = document.getElementById('app')!; app.innerHTML = `<div class="loading"><h2>无法读取状态</h2><p>${esc(error)}</p></div>`; }
}

document.addEventListener('click', async (event) => {
  const target = (event.target as HTMLElement).closest<HTMLElement>('[data-action]');
  if (!target || !snapshot) return;
  const action = target.dataset.action;
  const s = snapshot;
  if (action === 'dismiss-error') { ui.error = ''; render(); return; }
  if (action === 'switch-tab') { switchTab(target.dataset.tab ?? ''); return; }
  if (action === 'use-clipboard-entry') { await sendCommand({ kind: 'use_clipboard_entry', id: Number(target.dataset.id) }); return; }
  if (action === 'clear-clipboard-history') { if (!window.confirm(translate('清空剪贴板列表？\n\n只清空列表，不改动当前系统剪贴板。'))) return; await sendCommand({ kind: 'clear_clipboard_history' }); return; }
  if (action === 'show-add') { ui.pairingOpen = true; ui.error = ''; render(); return; }
  if (action === 'close-modal') { const hadPairing = !!s.pairing; ui.pairingOpen = false; if (hadPairing) { await sendCommand({ kind: 'cancel_pairing' }); } else render(); return; }
  if (action === 'begin-pairing') { ui.pairingOpen = true; await sendCommand({ kind: 'begin_pairing' }); return; }
  if (action === 'submit-pair') {
    const address = ui.address.trim(); const code = ui.code.trim();
    if (!address || !code) { ui.error = translate('请输入对方地址和配对码'); render(); return; }
    ui.pairingOpen = true; await sendCommand({ kind: 'submit_pairing', address, code }); return;
  }
  if (action === 'use-nearby') { ui.address = target.dataset.endpoint ?? ''; ui.pairingOpen = true; render(); document.getElementById('pair-code')?.focus(); return; }
  if (action === 'respond-pairing') { const accept = target.dataset.accept === 'true'; if (!accept) ui.pairingOpen = false; await sendCommand({ kind: 'respond_pairing', accept }); return; }
  if (action === 'toggle-pause') { await sendCommand({ kind: 'set_paused', paused: !s.paused }); return; }
  if (action === 'toggle-peer') { await sendCommand({ kind: 'set_peer_enabled', peer: target.dataset.peer ?? '', enabled: target.dataset.enabled !== 'true' }); return; }
  if (action === 'unpair') { const peer = s.peers.find((p) => p.id === target.dataset.peer); const prompt = isEnglish() ? `Unpair from “${peer?.name ?? 'this device'}”?\n\nThat device will no longer be able to exchange clipboard content or files with this device.` : `解除与“${peer?.name ?? '这台设备'}”的配对？\n\n对方之后无法再与这台设备交换剪贴板或文件。`; if (!window.confirm(prompt)) return; await sendCommand({ kind: 'unpair', peer: target.dataset.peer ?? '' }); return; }
  if (action === 'send-peer') { await sendCommand({ kind: 'send_current', peer: target.dataset.peer ?? '' }); return; }
  if (action === 'send-files') {
    const peer = target.dataset.peer ?? '';
    try {
      const picked = await open({ multiple: true, title: translate('选择要发送的文件') });
      if (!picked) return;
      const uris = Array.isArray(picked) ? picked : [picked];
      const paths = await invoke<string[]>('stage_android_files', { uris });
      await sendCommand({ kind: 'send_files', peer, paths });
    } catch (error) {
      ui.error = translate('无法准备所选文件') + '：' + (typeof error === 'string' ? error : String(error));
      render();
    }
    return;
  }
  if (action === 'cancel-transfer') { await sendCommand({ kind: 'cancel_transfer', id: target.dataset.transfer ?? '' }); return; }
  if (action === 'open-inbox') { await sendCommand({ kind: 'open_inbox' }); return; }
  if (action === 'toggle-autostart') { await sendCommand({ kind: 'set_autostart', enabled: !s.autostart }); return; }
  if (action === 'toggle-network-details') { ui.networkDetailsOpen = !ui.networkDetailsOpen; render(); return; }
  if (action === 'recheck-network') { await sendCommand({ kind: 'recheck_network' }); return; }
  if (action === 'open-network-settings') { await sendCommand({ kind: 'open_network_settings' }); return; }
  if (action === 'choose-inbox') {
    try {
      const selected = await open({ directory: true, multiple: false, title: translate('选择接收文件的保存位置'), defaultPath: s.inboxDir });
      if (typeof selected === 'string') {
        ui.inboxDir = '';
        await sendCommand({ kind: 'set_inbox_dir', dir: selected });
      }
    } catch (error) {
      ui.error = translate(`无法打开文件夹选择器：${String(error)}`);
      render();
    }
    return;
  }
  if (action === 'set-inbox') {
    const raw = (ui.inboxDir || (document.getElementById('inbox-path') as HTMLInputElement | null)?.value || '').trim();
    if (!raw) { ui.error = translate('请输入收件箱的绝对路径'); render(); return; }
    await sendCommand({ kind: 'set_inbox_dir', dir: raw }); ui.inboxDir = ''; return;
  }
  if (action === 'set-quota') {
    const raw = ui.quotaValue || (document.getElementById('quota-gb') as HTMLInputElement | null)?.value || '';
    const gb = Number(raw);
    if (!Number.isFinite(gb) || gb < 0.25) { ui.error = translate('配额至少为 0.25 GiB（256 MiB）'); render(); return; }
    await sendCommand({ kind: 'set_quota', bytes: Math.round(gb * 1024 ** 3) }); return;
  }
});

document.addEventListener('input', (event) => {
  const input = event.target as HTMLInputElement;
  const field = input.dataset.field;
  if (field === 'address') ui.address = input.value;
  else if (field === 'code') ui.code = input.value.toUpperCase();
  else if (field === 'quotaValue') ui.quotaValue = input.value;
  else if (field === 'inboxDir') ui.inboxDir = input.value;
  if (field === 'code') { const start = input.selectionStart; input.value = ui.code; try { input.setSelectionRange(start, start); } catch {} }
});

document.addEventListener('keydown', (event) => {
  if (event.key !== 'Enter') return;
  const input = event.target as HTMLInputElement | null;
  if (input && ['pair-address', 'pair-code'].includes(input.id ?? '')) { event.preventDefault(); document.querySelector<HTMLElement>('[data-action="submit-pair"]')?.click(); }
});

document.addEventListener('change', async (event) => {
  const select = event.target as HTMLSelectElement;
  if (select.id === 'language-select') {
    await sendCommand({ kind: 'set_language', language: select.value });
    return;
  }
  if (select.id !== 'retention-days') return;
  const days = Number(select.value);
  if (!Number.isFinite(days) || days < 0 || days > 365) { ui.error = translate('保留天数无效'); render(); return; }
  await sendCommand({ kind: 'set_retention', days });
});

document.addEventListener('keydown', (event) => {
  const tab = (event.target as HTMLElement).closest<HTMLElement>('[role="tab"]');
  if (!tab || (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight')) return;
  event.preventDefault();
  const current = TAB_IDS.indexOf(ui.activeTab);
  const offset = event.key === 'ArrowRight' ? 1 : -1;
  switchTab(TAB_IDS[(current + offset + TAB_IDS.length) % TAB_IDS.length]);
});

async function boot(): Promise<void> {
  render();
  await refresh();
  await listen<AppSnapshot>('lanclip-state', (event) => {
    const previous = snapshot?.pairing?.stage ?? null;
    const next = event.payload;
    if (ui.pairingOpen && previous !== null && next.pairing === null && next.activity?.success && next.activity.summary.startsWith('已与')) ui.pairingOpen = false;
    snapshot = next;
    render();
  });
}

boot().catch((error) => { const app = document.getElementById('app'); if (app) app.textContent = translate(`LanClip 启动失败：${error}`); });
