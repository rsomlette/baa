// Baa popup for Windows. Draws what `baa-core watch` sends and sends it commands; decides nothing.
// The Rust shell (src-tauri) runs the core and forwards each JSON line as the "baa" event.
const COLORS = {ok: '#2ecc71', falling: '#f39c12', tight: '#e6b800', critical: '#e74c3c'};
const GB = 1073741824;
const size = b => b >= GB ? `${(b / GB).toFixed(1)} GB` : `${Math.floor(b / 1048576)} MB`;
const ago = s => s < 90 ? 'just now' : s < 5400 ? `${Math.round(s / 60)} min ago` : s < 172800 ? `${Math.round(s / 3600)} h ago` : `${Math.round(s / 86400)} days ago`;
const esc = t => String(t ?? '').replace(/[&<>"]/g, c => ({'&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;'}[c]));
const woolFor = free => Math.min(1, Math.max(0, (70 - free) / 60));

let state = null, tab = 'memory', toast = '', settingsDraft = null;
const send = line => (window.__TAURI__?.core.invoke('send', {line}) ?? Promise.resolve(console.log('send', line)));

const bar = (fraction, color, block = false) =>
  `<div class="bar${block ? ' block' : ''}"><div class="fill" style="width:${Math.max(2, Math.min(1, fraction) * 100)}%;background:${color}"></div></div>`;

function sheep(wool) {
  const puffs = [[30, 34], [44, 28], [58, 30], [68, 38], [52, 44], [36, 44], [46, 36]].slice(0, 5 + Math.round(wool * 2));
  const body = puffs.map(([x, y]) => `<circle cx="${x}" cy="${y}" r="${9 + wool * 4}" fill="#f4f1ea"/>`).join('');
  return `<svg class="sheep" viewBox="0 0 100 80"><g fill="#3a3a3f"><rect x="34" y="52" width="5" height="18" rx="2"/><rect x="50" y="52" width="5" height="18" rx="2"/><rect x="60" y="52" width="5" height="18" rx="2"/></g>${body}<ellipse cx="78" cy="38" rx="9" ry="11" fill="#3a3a3f"/><circle cx="81" cy="35" r="1.6" fill="#fff"/></svg>`;
}

function drawSpark(canvas, free, color, minutesToRed) {
  const dpr = window.devicePixelRatio || 1, w = canvas.clientWidth, h = 30;
  canvas.width = w * dpr; canvas.height = h * dpr;
  const cx = canvas.getContext('2d'); cx.scale(dpr, dpr);
  const used = (free || []).slice(-180).map(v => 100 - v);
  if (used.length < 2) return;
  const lo = Math.max(0, Math.min(...used) - 10), span = Math.max(used.length, 30), ahead = minutesToRed ? Math.min(60, minutesToRed * 6) : 0;
  const x = i => w * i / (span + ahead), y = v => h - h * (v - lo) / (100 - lo);
  cx.strokeStyle = 'rgba(232,77,61,.35)'; cx.setLineDash([2, 3]); cx.beginPath(); cx.moveTo(0, y(85)); cx.lineTo(w, y(85)); cx.stroke(); cx.setLineDash([]);
  const start = span - used.length;
  cx.strokeStyle = color; cx.lineWidth = 1.6; cx.beginPath();
  used.forEach((v, i) => i ? cx.lineTo(x(start + i), y(v)) : cx.moveTo(x(start + i), y(v))); cx.stroke();
  if (ahead) { cx.strokeStyle = '#e84d3d'; cx.setLineDash([3, 3]); cx.beginPath(); cx.moveTo(x(span - 1), y(used[used.length - 1])); cx.lineTo(w, y(85)); cx.stroke(); }
}

// The leftovers one by one, so one can be freed without shearing everything.
function findingRows(st) {
  const busy = new Set(st.busy), groups = new Map();
  for (const f of st.findings) groups.set(f.culprit, [...(groups.get(f.culprit) ?? []), f]);
  return [...groups].map(([culprit, items]) => `<div class="section"><span>${esc(culprit)} · ${size(items.reduce((a, f) => a + f.bytes, 0))}</span></div>` +
    items.map(f => `<div class="junk"><div class="ic">${esc(f.emoji)}</div><div class="grow"><div class="t" style="font-size:12px" title="${esc(f.title)}">${esc(f.title)}</div>
      <div class="dim">${esc(f.detail)}</div></div><button class="btn" data-cmd="free ${esc(f.id)}" ${busy.has(f.id) ? 'disabled' : ''}>${busy.has(f.id) ? 'Freeing…' : esc(f.free_label)}</button></div>`).join('')).join('');
}

function memory(st) {
  const h = st.health, color = COLORS[h.id] ?? COLORS.ok, swap = (st.memory?.swap_used_bytes ?? 0) / GB;
  let html = `<div class="row" style="gap:14px">${sheep(woolFor(st.free_pct))}<div class="grow"><div><span class="big">${st.free_pct}</span><span class="dim"> % RAM free</span></div>
    <div class="title" style="color:${color}">● ${esc(h.title)}</div><div class="dim">${esc(h.line)}</div></div></div>
    <canvas id="spark"></canvas><div class="tiny right">last ${Math.max(1, Math.floor(st.spark.length / 6))} min · swap ${swap.toFixed(1)} GB</div>`;
  if (st.findings.length) {
    const busy = st.busy.length > 0;
    html += `<div class="card"><div class="grow"><div class="big" style="font-size:22px">${size(st.freeable_bytes)}</div><div class="dim">of wool to shear · ${st.findings.length} leftover${st.findings.length === 1 ? '' : 's'}</div></div>
      <button class="btn shear" data-cmd="free-all" ${busy ? 'disabled' : ''}>${busy ? 'Shearing…' : '✂️ Shear'}</button></div>`;
    html += findingRows(st);
  }
  const apps = st.apps.slice(0, 5), top = apps[0]?.bytes ?? 1;
  html += `<div class="section">USING THE MOST</div>` + apps.map(a => `<div class="row" style="margin-top:4px"><div class="appname"><div class="t" title="${esc(a.name)}">${esc(a.name)}</div>${a.what ? `<div class="tiny">${esc(a.what)}</div>` : ''}</div>${bar(a.bytes / top, color)}<div class="size">${size(a.bytes)}</div></div>`).join('');
  return html;
}

function gpuTab(st) {
  return st.gpus.map(g => {
    const pct = g.total_bytes ? 100 * g.free_bytes / g.total_bytes : 100, used = g.total_bytes - g.free_bytes;
    const level = pct < st.settings.crit ? 'critical' : pct < st.settings.warn ? 'tight' : 'ok', color = COLORS[level], top = g.processes[0]?.used_bytes ?? 1;
    return `<div class="row" style="align-items:flex-end"><div class="grow"><span class="big">${Math.round(pct)}</span><span class="dim"> % VRAM free</span></div><span class="dim">${g.utilization}% busy</span></div>
      ${bar(used / g.total_bytes, color, true)}<div class="row" style="margin-top:4px"><div class="dim grow">${esc(g.name)}</div><div class="dim">${size(used)} used of ${size(g.total_bytes)}</div></div>
      <canvas data-gpu-spark="${esc(g.uuid)}"></canvas><div class="tiny right">last ${Math.max(1, Math.floor((g.spark || []).length / 6))} min</div>
      <div class="section">USING THE MOST</div>${g.processes.length ? '' : '<div class="dim" style="margin-top:4px">nothing is using it right now</div>'}
      ${g.processes.slice(0, 8).map(p => `<div class="row" style="margin-top:4px"><div class="appname t">${esc(String(p.name).split(' ')[0])}</div>${bar(p.used_bytes / top, color)}<div class="size">${size(p.used_bytes)}</div></div>`).join('')}`;
  }).join('');
}

function junkRow(j, busy, cached) {
  const working = busy.has(j.id), blocked = j.blocked_by || cached;
  const verb = j.fix?.trash ? 'Trash' : j.review ? 'Remove' : 'Clear';
  return `<div class="junk"><div class="ic">${esc(j.icon)}</div><div class="grow"><div class="title" style="font-weight:400;font-size:12px">${esc(j.title)}</div>
    <div class="dim" style="${j.blocked_by ? 'color:#f39c12' : ''}">${esc(j.blocked_by ?? j.detail)}</div></div>
    <button class="btn" data-cmd="clean ${esc(j.id)}" ${working || blocked ? 'disabled' : ''}>${working ? 'Working…' : `${verb} ${size(j.bytes)}`}</button></div>`;
}

function scanStatus(d) {
  if (!d.scanned) return '';
  const secs = d.scanned_at ? Math.max(0, Date.now() / 1000 - d.scanned_at) : 0;
  return d.scanning
    ? `<div class="tiny" style="margin-top:6px">↻ refreshing…${d.cached ? ` · this list is from ${ago(secs)}, buttons wait for the new one` : ''}</div>`
    : `<div class="row" style="margin-top:6px"><span class="tiny grow">scanned ${ago(secs)}${d.cached ? ' · buttons unlock after a rescan' : ''}</span><button class="link" data-cmd="disk-scan">↻ Rescan</button></div>`;
}

function disk(st) {
  const d = st.disk, busy = new Set(st.busy);
  const junk = d.junk.filter(j => !j.review), review = d.junk.filter(j => j.review);
  let html = `<div class="row" style="align-items:flex-end"><div class="grow"><span class="big">${d.total_bytes ? (d.free_bytes / 1e9).toFixed(1) : '…'}</span><span class="dim"> GB free</span></div>${d.total_bytes ? `<span class="dim">of ${size(d.total_bytes)}</span>` : ''}</div>`;
  if (d.total_bytes) html += bar(1 - d.free_bytes / d.total_bytes, d.low ? COLORS.critical : '#3584e4', true);
  html += scanStatus(d);
  if (!d.scanned) {
    html += `<div class="center" style="margin:16px 0 8px"><div class="title">${d.scanning ? '🔍 scanning your disk…' : "🔍 your disk hasn't been scanned yet"}</div>
      <div class="dim">${d.scanning ? (d.last_scan_secs ? `last time it took ${Math.round(d.last_scan_secs)} s` : 'the first one usually takes under a minute') : 'scans only run when you ask'}</div>
      <div class="tiny">looking for caches, old builds and what agents left behind</div>${d.scanning ? '' : '<button class="btn" style="margin-top:10px" data-cmd="disk-scan">🔍 Scan disk</button>'}</div>`;
  } else if (!junk.length && !review.length) html += '<div class="title" style="margin-top:12px">✨ nothing to clean up</div>';
  if (junk.length) html += `<div class="section"><span>DEV JUNK</span><span>${size(junk.reduce((a, j) => a + j.bytes, 0))} you can clear</span></div>` + junk.slice(0, 6).map(j => junkRow(j, busy, d.cached)).join('');
  if (review.length) html += `<div class="section"><span>LEFT BY AGENTS</span><span>check each one</span></div>` + review.slice(0, 6).map(j => junkRow(j, busy, d.cached)).join('') + (review.length > 6 ? `<div class="tiny">+${review.length - 6} more</div>` : '');
  return html;
}

const NAMES = {ram: 'Memory', disk: 'Disk', gpu: 'GPU'};
const MODES = [['both', 'Bar + %'], ['bar', 'Bar'], ['percent', '%'], ['off', 'Hide']];
const EMOJI = {ram: '🐑', disk: '💾', gpu: '🎮'};
function preview(st, rows) {
  const pictures = rows.some(r => r.show === 'percent');
  const parts = rows.filter(r => r.show !== 'off').map(r => {
    const free = r.what === 'ram' ? st.free_pct : r.what === 'disk' ? (st.disk.total_bytes ? 100 * st.disk.free_bytes / st.disk.total_bytes : null) : (st.gpus?.[0]?.total_bytes ? 100 * st.gpus[0].free_bytes / st.gpus[0].total_bytes : null);
    if (free == null) return '';
    const used = Math.max(.04, 1 - free / 100), bar = r.show === 'both' || r.show === 'bar' ? `<span class="pbar"><i style="height:${Math.round(used * 100)}%"></i></span>` : '';
    const num = r.show === 'both' || r.show === 'percent' ? `<span>${pictures ? EMOJI[r.what] + ' ' : ''}${Math.round(free)}%</span>` : '';
    return `<span class="pitem" title="${NAMES[r.what]}">${bar}${num}</span>`;
  }).join('');
  return `<div class="preview"><div class="tiny">YOUR MENU BAR NOW</div><div class="pbox">${parts || '<span class="dim">nothing</span>'}</div></div>`;
}
function settings(st) {
  const rows = st.settings.bar.map(x => ({...x}));
  for (const w of ['ram', 'disk', 'gpu']) if (!rows.some(r => r.what === w)) rows.push({what: w, show: 'off'});
  settingsDraft = rows;
  return `<div class="row"><button class="link" data-tab="memory">← Back</button><div class="title grow center">Customize menu bar</div><span style="width:40px"></span></div>
    ${preview(st, rows)}
    <div class="section"><span>WHAT TO SHOW, TOP TO BOTTOM = LEFT TO RIGHT</span></div>
    ${rows.map((r, i) => `<div class="setrow"><div class="row"><div class="grow title">${NAMES[r.what]}${r.what === 'gpu' && !st.gpus?.length ? ' <span class="dim">(none on this Mac)</span>' : ''}</div>
      <button class="btn mini" data-move="${i},-1" ${i === 0 ? 'disabled' : ''} title="Move left">▲</button>
      <button class="btn mini" data-move="${i},1" ${i === rows.length - 1 ? 'disabled' : ''} title="Move right">▼</button></div>
      <div class="seg">${MODES.map(([m, label]) => `<button class="${r.show === m ? 'on' : ''}" data-mode="${i},${m}">${label}</button>`).join('')}</div></div>`).join('')}
    <div class="dim" style="margin-top:14px">Or say what you want and your own Claude sets it up (only this sentence is sent):</div>
    <input type="text" id="ask" placeholder="e.g. just memory and disk, numbers only">
    <div class="tiny" style="margin-top:10px">When anything is set to just a number, the numbers get an emoji (🐑 memory, 💾 disk, 🎮 GPU) so you can tell them apart. Bars and numbers turn amber and red at the same lines. A hidden item still warns you.</div>`;
}

function applyBar(rows) {
  const spec = rows.filter(r => r.show !== 'off').map(r => `${r.what}:${r.show}`).join(',');
  if (spec) send(`set bar ${spec}`);   // never send an empty bar
}

function render() {
  const app = document.getElementById('app');
  const scroll = app.scrollTop, typed = document.getElementById('ask')?.value;
  if (!state) { app.textContent = 'starting…'; return; }
  const st = state, tabs = [['memory', 'Memory'], ['disk', 'Disk']];
  if (st.gpus?.length) tabs.push(['gpu', 'GPU']);
  if (tab === 'gpu' && !st.gpus?.length) tab = 'memory';
  let html = '';
  if (tab === 'settings') html = settings(st);
  else {
    html = `<div class="tabrow"><div class="tabs">${tabs.map(([id, t]) => `<button class="tab${tab === id ? ' on' : ''}" data-tab="${id}">${t}</button>`).join('')}</div><button class="gear" data-tab="settings" title="Customize the menu bar icon">⚙︎ Menu bar</button></div>`;
    html += tab === 'disk' ? disk(st) : tab === 'gpu' ? gpuTab(st) : memory(st);
  }
  if (toast) html += `<div class="toast">✓ ${esc(toast)}</div>`;
  const sc = st.score;
  html += `<div class="foot"><span class="dim grow">${sc.all > 0 ? `🐑 baa'd ${size(sc.today)} today · ${size(sc.all)} all time` : "🐑 nothing baa'd yet"}</span><button class="link" data-cmd="set muted ${st.settings.muted ? 'off' : 'on'}" title="${st.settings.muted ? 'Unmute' : 'Mute'}">${st.settings.muted ? '🔇' : '🔊'}</button>${tab === 'settings' ? '' : '<button class="link" data-tab="settings">⚙ Customize menu bar</button>'}<button class="link" data-quit>Quit</button></div>`;
  app.innerHTML = html;
  app.scrollTop = scroll;
  window.__TAURI__?.core.invoke('fit', {height: app.offsetHeight});
  if (typed) { const el = document.getElementById('ask'); if (el) el.value = typed; }
  const spark = document.getElementById('spark'); if (spark) drawSpark(spark, st.spark, COLORS[st.health.id] ?? COLORS.ok, st.minutes_to_red);
  document.querySelectorAll('[data-gpu-spark]').forEach(c => {
    const g = st.gpus.find(x => x.uuid === c.dataset.gpuSpark), pct = g.total_bytes ? 100 * g.free_bytes / g.total_bytes : 100;
    drawSpark(c, g.spark, COLORS[pct < st.settings.crit ? 'critical' : pct < st.settings.warn ? 'tight' : 'ok'], null);
  });
}

document.addEventListener('click', e => {
  const el = e.target.closest('[data-cmd],[data-tab],[data-move],[data-mode],[data-quit]');
  if (!el) return;
  if ('quit' in el.dataset) window.__TAURI__?.core.invoke('quit');
  else if (el.dataset.cmd) send(el.dataset.cmd);
  else if (el.dataset.tab) { tab = el.dataset.tab; render(); }
  else if (el.dataset.move) { const [i, d] = el.dataset.move.split(',').map(Number); const r = settingsDraft; [r[i + d], r[i]] = [r[i], r[i + d]]; applyBar(r); }
  else if (el.dataset.mode) { const [i, m] = el.dataset.mode.split(','); settingsDraft[Number(i)].show = m; applyBar(settingsDraft); }
});
document.addEventListener('keydown', e => {
  if (e.key === 'Enter' && e.target.id === 'ask' && e.target.value.trim()) { send(`bar-ask ${e.target.value.trim()}`); e.target.value = ''; }
});

function onMessage(msg) {
  if (msg.type === 'state') { state = msg; render(); }
  else if (msg.type === 'toast') { toast = msg.text; render(); setTimeout(() => { if (toast === msg.text) { toast = ''; render(); } }, 6000); }
}
if (window.__TAURI__) window.__TAURI__.event.listen('baa', e => onMessage(e.payload));
window.baaFeed = onMessage;   // dev.html feeds sample state through this
