'use strict';

const T = window.__TAURI__;
const viewEl = document.getElementById('view');

let S = null;          // latest state from the app
let page = 'home';     // home | pair | settings
let pairingOn = false; // what we last told the app about the Add device screen
let doneTimer = null;

// ------------------------------------------------------------------ icons

const PATHS = {
  phone: '<rect x="7" y="2.5" width="10" height="19" rx="2.5"/><path d="M11 18h2"/>',
  tablet: '<rect x="4" y="2.5" width="16" height="19" rx="2.5"/><path d="M11 18h2"/>',
  devices: '<path d="M8.5 18H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h11a2 2 0 0 1 2 2v1.5"/><rect x="12" y="10.5" width="9" height="11" rx="2"/>',
  upload: '<path d="M12 15V4"/><path d="M7.5 8.5 12 4l4.5 4.5"/><path d="M5 15v3a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-3"/>',
  up: '<path d="M12 19V5"/><path d="M6 11l6-6 6 6"/>',
  down: '<path d="M12 5v14"/><path d="M6 13l6 6 6-6"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z"/><path d="M14 3v5h5"/>',
  x: '<path d="M6 6l12 12"/><path d="M18 6 6 18"/>',
  minus: '<path d="M6 12h12"/>',
  back: '<path d="M15 5l-7 7 7 7"/>',
  check: '<path d="M5 12.5l4.5 4.5L19 7.5"/>',
  plus: '<path d="M12 5v14"/><path d="M5 12h14"/>',
  alert: '<circle cx="12" cy="12" r="9"/><path d="M12 7.5v5"/><path d="M12 16.2v.1"/>',
  clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>',
};

const icon = (name) => `<svg class="i" viewBox="0 0 24 24" aria-hidden="true">${PATHS[name]}</svg>`;

const LOGO = document.querySelector('.brand .logo').outerHTML.replace('id="lg"', 'id="lg2"').replace('url(#lg)', 'url(#lg2)');

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

// ---------------------------------------------------------------- helpers

function size(n) {
  if (n == null || n < 0) return '';
  if (n < 1000) return `${n} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let i = 0;
  let v = n / 1024;
  while (v >= 999.5 && i < units.length - 1) { v /= 1024; i++; }
  return `${v < 9.95 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

function ago(ms) {
  const s = Math.max(0, (Date.now() - ms) / 1000);
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  const d = new Date(ms);
  if (s < 172800) return 'yesterday';
  return d.toLocaleDateString(undefined, { day: 'numeric', month: 'short' });
}

const invoke = (cmd, args) => (T ? T.core.invoke(cmd, args) : mockInvoke(cmd, args));

const ALL = 'all'; // the target that means every paired device
const target = () => S && S.devices.find((d) => d.id === S.target);

// The icon of a phone or a tablet.
const kindIcon = (d) => icon(d && d.kind === 'tablet' ? 'tablet' : 'phone');

// ------------------------------------------------------------------ pages

function deviceCard(d, many) {
  return `<button class="device ${d.online ? 'online' : ''} ${many && d.id === S.target ? 'selected' : ''}" data-act="target" data-id="${esc(d.id)}">
    <span class="tile">${kindIcon(d)}</span>
    <span class="d-text">
      <span class="d-name">${esc(d.name)}</span>
      <span class="status"><i class="dot"></i>${d.online ? 'Connected' : 'Offline'}</span>
    </span>
    ${many ? `<span class="radio">${icon('check')}</span>` : ''}
  </button>`;
}

function allCard() {
  return `<button class="device ${S.target === ALL ? 'selected' : ''}" data-act="target" data-id="${ALL}">
    <span class="tile">${icon('devices')}</span>
    <span class="d-text">
      <span class="d-name">All devices</span>
      <span class="status">Send to every device at once</span>
    </span>
    <span class="radio">${icon('check')}</span>
  </button>`;
}

function transferRow(t) {
  const live = t.state === 'active' || t.state === 'waiting';
  const out = t.dir === 'out';
  const items = t.items || t.files;
  const more = items > 1 ? ` <em>+ ${items - 1} more</em>` : '';
  const count = t.files > 1 && t.files !== items ? `${t.files} files · ` : '';
  let cls = out ? '' : 'in';
  let ic = out ? 'up' : 'down';
  let sub;
  if (t.state === 'waiting') {
    sub = `Waiting for ${esc(t.device_name)}…`;
    cls = 'idle';
    ic = 'clock';
  } else if (t.state === 'active') {
    const pct = t.bytes > 0 ? ` · ${Math.min(100, Math.floor((t.done * 100) / t.bytes))}%` : '';
    sub = `${out ? 'Sending to' : 'Receiving from'} ${esc(t.device_name)}${pct}`;
  } else if (t.state === 'done') {
    const skipped = t.skipped ? ` · ${t.skipped} skipped` : '';
    sub = `${out ? 'To' : 'From'} ${esc(t.device_name)} · ${count}${size(t.bytes)}${skipped} · ${ago(t.time)}`;
  } else if (t.state === 'cancelled') {
    sub = `Cancelled · ${ago(t.time)}`;
    cls = 'idle';
    ic = 'x';
  } else {
    sub = `${out ? "Couldn't send to" : "Couldn't receive from"} ${esc(t.device_name)}`;
    cls = 'bad';
    ic = 'alert';
  }
  const pct = t.bytes > 0 ? Math.min(100, (t.done / t.bytes) * 100) : 0;
  const bar = live
    ? `<span class="bar ${t.state === 'waiting' || t.bytes < 0 ? 'wait' : ''}"><i style="width:${pct.toFixed(1)}%"></i></span>`
    : '';
  const canOpen = t.state === 'done' && t.path;
  const action = live
    ? `<button class="icon-btn" data-act="cancel" data-id="${esc(t.id)}" title="Cancel">${icon('x')}</button>`
    : canOpen
      ? `<button class="icon-btn" data-act="reveal" data-id="${esc(t.id)}" title="Show in folder">${icon('folder')}</button>`
      : '';
  return `<div class="row ${canOpen ? 'clickable' : ''}" ${canOpen ? `data-act="open" data-id="${esc(t.id)}" data-single="${t.files === 1 && items === 1}" data-dir="${t.dir}"` : ''}>
    <span class="r-icon ${cls}">${icon(ic)}</span>
    <span class="r-text">
      <span class="r-name">${esc(t.name)}${more}</span>
      <span class="r-sub">${sub}</span>
      ${bar}
    </span>
    ${action}
  </div>`;
}

function homePage() {
  const many = S.devices.length > 1;
  const tg = target();
  let dropSub = '';
  if (S.target === ALL) {
    dropSub = S.devices.some((d) => d.online)
      ? 'or paste them with Ctrl+V · sends to all devices'
      : 'All devices are offline. Files are sent as soon as they connect.';
  } else if (tg) {
    dropSub = tg.online
      ? `or paste them with Ctrl+V${many ? ` · sends to ${esc(tg.name)}` : ''}`
      : `${esc(tg.name)} is offline. Files are sent as soon as it connects.`;
  }
  const finished = S.transfers.some((t) => t.state !== 'active' && t.state !== 'waiting');
  return `
  <section>
    <div class="sec-head">
      <span class="label">Devices</span>
      <button class="link" data-act="add">${icon('plus')}Add device</button>
    </div>
    <div class="devices ${many ? 'many' : ''}">${S.devices.map((d) => deviceCard(d, many)).join('')}${many ? allCard() : ''}</div>
  </section>
  <section>
    <div class="drop" data-act="files">
      <span class="drop-icon">${icon('upload')}</span>
      <span class="drop-title">Drop files or folders here</span>
      <span class="drop-sub">${dropSub}</span>
      <div class="drop-buttons">
        <button class="btn primary" data-act="files">${icon('file')}Choose files</button>
        <button class="btn secondary" data-act="folder">${icon('folder')}Choose folder</button>
      </div>
    </div>
  </section>
  <section>
    <div class="sec-head">
      <span class="label">Recent</span>
      ${finished ? '<button class="link" data-act="clear">Clear</button>' : ''}
    </div>
    <div class="card recent">${
      S.transfers.length
        ? S.transfers.map(transferRow).join('')
        : '<div class="empty">Files you send and receive show up here.</div>'
    }</div>
  </section>`;
}

function confirmPage(p) {
  let title = 'Tap Accept on the other device';
  let status = `<span class="pulse"></span>&nbsp;Waiting for you to accept there…`;
  let statusCls = '';
  let tileCls = '';
  let tile = kindIcon(p);
  let buttons = '<button class="btn secondary" data-act="pair-cancel">Cancel</button>';
  if (p.state === 'asked') {
    // The phone or tablet asked; the answer is given here.
    title = 'Pair with this device?';
    status = 'Once paired, its files arrive without asking.';
    buttons = `<button class="btn secondary" data-act="pair-answer" data-accept="0">Decline</button>
      <button class="btn primary" data-act="pair-answer" data-accept="1">Accept</button>`;
  } else if (p.state === 'connecting') {
    status = `<span class="pulse"></span>&nbsp;Connecting…`;
  } else if (p.state === 'done') {
    title = 'All set';
    status = `${icon('check')}Paired`;
    statusCls = 'good';
    tileCls = 'good';
    tile = icon('check');
    buttons = '';
  } else if (p.state === 'declined' || p.state === 'failed') {
    title = p.state === 'declined' ? 'Declined on the other device' : "Couldn't pair";
    status = p.state === 'declined' ? 'Nothing was paired.' : 'Check that both are on the same Wi-Fi, then try again.';
    tileCls = 'bad';
    tile = icon('x');
    buttons = `<button class="btn secondary" data-act="pair-cancel">Back</button>
      <button class="btn primary" data-act="pair" data-id="${esc(p.id)}">Try again</button>`;
  }
  return `<div class="confirm-view">
    <div class="big-tile ${tileCls}">${tile}</div>
    <h1>${title}</h1>
    <p class="lead"><b>${esc(p.name)}</b></p>
    <div class="confirm-status ${statusCls}">${status}</div>
    <div class="spacer"></div>
    <div class="actions">${buttons}</div>
  </div>`;
}

function pairPage() {
  if (S.pairing) return confirmPage(S.pairing);
  const first = S.devices.length === 0;
  const head = first
    ? `<div class="hero">${LOGO}<h1>Welcome to Harbor</h1>
        <p class="lead">Pair a phone or tablet once. After that, files just arrive.</p></div>`
    : `<div class="page-head"><button class="icon-btn" data-act="home" title="Back">${icon('back')}</button><h1>Add a device</h1></div>`;
  const found = S.nearby.length
    ? `<div class="devices pick">${S.nearby
        .map(
          (n) => `<button class="device" data-act="pair" data-id="${esc(n.id)}">
            <span class="tile">${kindIcon(n)}</span>
            <span class="d-text"><span class="d-name">${esc(n.name)}</span><span class="status">Ready to pair</span></span>
            <span class="go">Pair</span>
          </button>`,
        )
        .join('')}</div>`
    : `<div class="card searching"><span class="pulse"></span>Looking for devices…</div>`;
  return `${head}
  <div class="card steps">
    <div class="step"><span class="num">1</span><p>Install Harbor on your phone or tablet<small>It must be on the same Wi-Fi as this PC.</small></p></div>
    <div class="step"><span class="num">2</span><p>Choose it below, or choose this PC there</p></div>
  </div>
  ${found}`;
}

function settingsPage() {
  const devices = S.devices.length
    ? S.devices
        .map(
          (d) => `<div class="field"><div class="field-row paired ${d.online ? 'online' : ''}">
            <span class="tile">${kindIcon(d)}</span>
            <div class="d-text"><span class="d-name">${esc(d.name)}</span><span class="status"><i class="dot"></i>${d.online ? 'Connected' : 'Offline'}</span></div>
            <button class="link danger" data-act="remove" data-id="${esc(d.id)}" data-name="${esc(d.name)}">Remove</button>
          </div></div>`,
        )
        .join('')
    : '<div class="empty">No paired devices yet.</div>';
  return `<div class="page-head"><button class="icon-btn" data-act="home" title="Back">${icon('back')}</button><h1>Settings</h1></div>
  <div class="card">
    <div class="field">
      <div class="field-title">This PC's name</div>
      <input type="text" id="name" maxlength="64" value="${esc(S.name)}" spellcheck="false">
    </div>
    <div class="field">
      <div class="field-title">Received files go to</div>
      <div class="field-sub">${esc(S.download_dir)}</div>
      <div class="buttons">
        <button class="btn small secondary" data-act="choose-dir">Change</button>
        <button class="btn small secondary" data-act="open-dir">Open folder</button>
      </div>
    </div>
    <div class="field">
      <button class="field-row" data-act="autostart" style="text-align:left;width:100%">
        <div><div class="field-title">Start with Windows</div><div class="field-sub">Harbor waits in the tray, ready to receive.</div></div>
        <span class="switch ${S.autostart ? 'on' : ''}"></span>
      </button>
    </div>
  </div>
  <section>
    <div class="sec-head"><span class="label">Paired devices</span></div>
    <div class="card">${devices}</div>
  </section>
  <div class="version">Harbor ${esc(S.version)}</div>`;
}

// ----------------------------------------------------------------- render

function morph(a, b) {
  if (a.nodeType !== b.nodeType || a.nodeName !== b.nodeName) {
    a.replaceWith(b);
    return;
  }
  if (a.nodeType === 3) {
    if (a.data !== b.data) a.data = b.data;
    return;
  }
  if (a.nodeType !== 1) return;
  for (const { name, value } of [...b.attributes]) {
    if (a.getAttribute(name) !== value) a.setAttribute(name, value);
  }
  for (const { name } of [...a.attributes]) {
    if (!b.hasAttribute(name)) a.removeAttribute(name);
  }
  if (a.tagName === 'INPUT') {
    if (document.activeElement !== a && a.value !== b.getAttribute('value')) a.value = b.getAttribute('value');
    return;
  }
  const old = [...a.childNodes];
  const next = [...b.childNodes];
  for (let i = 0; i < next.length; i++) {
    if (i < old.length) morph(old[i], next[i]);
    else a.appendChild(next[i]);
  }
  for (let i = next.length; i < old.length; i++) old[i].remove();
}

function currentPage() {
  if (!S) return 'home';
  if (S.pairing) return 'pair';
  if (page === 'settings') return 'settings';
  if (S.devices.length === 0 || page === 'pair') return 'pair';
  return 'home';
}

function render() {
  if (!S) return;
  const p = currentPage();
  const html = p === 'home' ? homePage() : p === 'pair' ? pairPage() : settingsPage();
  const next = document.createElement('main');
  next.id = 'view';
  next.dataset.page = p;
  next.innerHTML = html;
  if (viewEl.dataset.page !== p) viewEl.scrollTop = 0;
  morph(viewEl, next);

  const wantPairing = p === 'pair';
  if (wantPairing !== pairingOn) {
    pairingOn = wantPairing;
    invoke('set_pairing_mode', { on: wantPairing });
  }
  if (S.pairing && S.pairing.state === 'done') {
    if (!doneTimer) {
      doneTimer = setTimeout(() => {
        doneTimer = null;
        page = 'home';
        invoke('cancel_pairing');
        render();
      }, 1400);
    }
  }
}

function setState(s) {
  S = s;
  render();
}

// ---------------------------------------------------------------- actions

function fillHeader() {
  document.querySelector('[data-act="settings"]').innerHTML = icon('gear');
  document.querySelector('[data-act="minimize"]').innerHTML = icon('minus');
  document.querySelector('[data-act="close"]').innerHTML = icon('x');
}

document.addEventListener('click', (e) => {
  const el = e.target.closest('[data-act]');
  if (!el || !S) return;
  const id = el.dataset.id;
  const tg = S.target;
  switch (el.dataset.act) {
    case 'settings': page = page === 'settings' ? 'home' : 'settings'; render(); break;
    case 'home': page = 'home'; if (S.pairing) invoke('cancel_pairing'); render(); break;
    case 'add': page = 'pair'; render(); break;
    case 'minimize': invoke('minimize'); break;
    case 'close': invoke('close'); break;
    case 'target': invoke('set_target', { id }); break;
    case 'files': if (tg) invoke('pick_files', { device: tg }); break;
    case 'folder': if (tg) invoke('pick_folder', { device: tg }); break;
    case 'cancel': invoke('cancel_transfer', { id }); break;
    case 'reveal': invoke('reveal_transfer', { id }); break;
    case 'open':
      invoke(el.dataset.single === 'true' && el.dataset.dir === 'in' ? 'open_transfer' : 'reveal_transfer', { id });
      break;
    case 'clear': invoke('clear_history'); break;
    case 'pair': invoke('start_pairing', { id }); break;
    case 'pair-cancel': invoke('cancel_pairing'); break;
    case 'pair-answer': invoke('answer_pairing', { accept: el.dataset.accept === '1' }); break;
    case 'remove':
      if (el.dataset.sure) invoke('remove_device', { id });
      else {
        el.dataset.sure = '1';
        el.textContent = 'Remove?';
        setTimeout(() => { delete el.dataset.sure; el.textContent = 'Remove'; }, 3000);
      }
      break;
    case 'choose-dir': invoke('choose_download_dir'); break;
    case 'open-dir': invoke('open_downloads'); break;
    case 'autostart': invoke('set_autostart', { on: !S.autostart }); break;
    default: return;
  }
  e.stopPropagation();
});

document.addEventListener('change', (e) => {
  if (e.target.id === 'name') invoke('set_name', { name: e.target.value });
});

document.addEventListener('keydown', (e) => {
  const typing = e.target.tagName === 'INPUT';
  if (typing && e.key === 'Enter') e.target.blur();
  if (!typing && e.ctrlKey && e.key.toLowerCase() === 'v' && S && S.target && currentPage() === 'home') {
    invoke('send_clipboard', { device: S.target });
  }
  if (e.key === 'Escape' && page !== 'home') {
    page = 'home';
    if (S && S.pairing) invoke('cancel_pairing');
    render();
  }
});

document.addEventListener('contextmenu', (e) => {
  if (e.target.tagName !== 'INPUT') e.preventDefault();
});

// Files dragged in from Explorer.
function deviceAt(pos) {
  const dpr = window.devicePixelRatio || 1;
  const el = document.elementFromPoint(pos.x / dpr, pos.y / dpr);
  return el ? el.closest('.devices.many .device') : null;
}

function onDrag(ev) {
  const p = ev.payload;
  document.querySelectorAll('.drop-hover').forEach((n) => n.classList.remove('drop-hover'));
  if (!S || currentPage() !== 'home') return;
  if (p.type === 'enter' || p.type === 'over') {
    document.body.classList.add('dragging');
    const card = p.position && deviceAt(p.position);
    if (card) card.classList.add('drop-hover');
  } else {
    document.body.classList.remove('dragging');
    if (p.type === 'drop' && p.paths && p.paths.length) {
      const card = p.position && deviceAt(p.position);
      const device = card ? card.dataset.id : S.target;
      if (device) invoke('send_paths', { device, paths: p.paths });
    }
  }
}

// ------------------------------------------------------------------ start

fillHeader();

if (T) {
  T.event.listen('state', (e) => setState(e.payload));
  T.event.listen('goto', (e) => { page = e.payload; render(); });
  T.webview.getCurrentWebview().onDragDropEvent(onDrag);
  invoke('get_state').then((s) => {
    setState(s);
    requestAnimationFrame(() => invoke('ready'));
  });
  setInterval(render, 30000);
} else {
  startMock();
}

// ------------------------------------------------- preview without the app

function mockInvoke(cmd, args) {
  console.log('invoke', cmd, args);
  return Promise.resolve();
}

function startMock() {
  const q = new URLSearchParams(location.search);
  const kind = q.get('mock') || 'home';
  const now = Date.now();
  const phone = { id: 'a', name: 'Pixel 9', online: true };
  const tab = { id: 'b', name: 'Pixel Tablet', online: false, kind: 'tablet' };
  const base = {
    name: 'DESKTOP-PC', devices: [phone], target: 'a', nearby: [], pairing: null, transfers: [],
    download_dir: 'C:\\Users\\you\\Downloads', autostart: true, version: '0.1.0',
  };
  const t = (o) => ({ id: String(Math.random()), device_id: 'a', device_name: 'Pixel 9', dir: 'out', name: 'file', items: 0, files: 1, bytes: 1000, done: 0, state: 'done', skipped: 0, path: 'x', time: now, ...o });
  const transfers = [
    t({ name: 'Holiday video.mp4', bytes: 812000000, done: 388000000, state: 'active' }),
    t({ name: 'IMG_20261224_181500.jpg', dir: 'in', files: 12, bytes: 48200000, time: now - 4 * 60000 }),
    t({ name: 'Invoice December.pdf', bytes: 284000, time: now - 3 * 3600000 }),
    t({ name: 'Project files', items: 1, files: 148, bytes: 2210000000, time: now - 5 * 3600000 }),
    t({ name: 'Backup.zip', bytes: 5210000000, state: 'failed', time: now - 6 * 3600000 }),
    t({ name: 'Screenshot_2026.png', dir: 'in', bytes: 1900000, time: now - 30 * 3600000 }),
  ];
  const states = {
    home: { ...base, transfers },
    empty: { ...base },
    all: { ...base, devices: [phone, tab], target: 'all', transfers: [t({ name: 'Notes.docx', device_name: 'Pixel Tablet', bytes: 52000 }), t({ name: 'Notes.docx', bytes: 52000 })] },
    two: { ...base, devices: [phone, tab], transfers: [t({ name: 'Notes.docx', device_name: 'Pixel Tablet', state: 'waiting', bytes: 52000 }), ...transfers.slice(1, 3)] },
    welcome: { ...base, devices: [], target: null },
    found: { ...base, devices: [], target: null, nearby: [{ id: 'a', name: 'Pixel 9' }] },
    add: { ...base, nearby: [{ id: 'b', name: 'Pixel Tablet', kind: 'tablet' }] },
    confirm: { ...base, devices: [], target: null, pairing: { id: 'a', name: 'Pixel 9', state: 'waiting' } },
    paired: { ...base, devices: [], target: null, pairing: { id: 'a', name: 'Pixel 9', state: 'done' } },
    declined: { ...base, devices: [], target: null, pairing: { id: 'a', name: 'Pixel 9', state: 'declined' } },
    asked: { ...base, pairing: { id: 'b', name: 'Pixel Tablet', kind: 'tablet', state: 'asked' } },
    settings: { ...base, devices: [phone, tab] },
  };
  if (kind === 'settings') page = 'settings';
  if (kind === 'add') page = 'pair';
  setState(states[kind] || states.home);
  if (q.get('drag')) document.body.classList.add('dragging');
}
