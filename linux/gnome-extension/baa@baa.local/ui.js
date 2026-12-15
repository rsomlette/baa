// Baa popover for GNOME Shell. Draws what `baa-core watch` sends; decides nothing.
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

const COLORS = {ok: [0.18, 0.8, 0.44], falling: [0.95, 0.61, 0.07], tight: [0.9, 0.72, 0], critical: [0.91, 0.3, 0.24]};
const USAGE_COLORS = ['#3584e4', '#2ec27e', '#f5c211', '#e66100', '#9141ac', '#1a9fb5'];
const hex = c => '#' + c.map(v => Math.round(v * 255).toString(16).padStart(2, '0')).join('');
const size = b => b >= 1073741824 ? `${(b / 1073741824).toFixed(1)} GB` : `${Math.floor(b / 1048576)} MB`;
const ago = secs => secs < 90 ? 'just now' : secs < 5400 ? `${Math.round(secs / 60)} min ago` : secs < 172800 ? `${Math.round(secs / 3600)} h ago` : `${Math.round(secs / 86400)} days ago`;
const woolFor = free => Math.min(1, Math.max(0, (70 - free) / 60));

function ellipse(cr, x, y, w, h) {
    cr.save();
    cr.translate(x + w / 2, y + h / 2);
    cr.scale(w / 2, h / 2);
    cr.newSubPath();
    cr.arc(0, 0, 1, 0, 2 * Math.PI);
    cr.restore();
}

function drawSheep(area, wool) {
    const [width, height] = area.get_surface_size();
    const cr = area.get_context();
    const ink = 0.78;   // the shell panel is dark
    const k = Math.min(width / 100, height / 80);
    cr.translate((width - 100 * k) / 2, (height - 80 * k) / 2);
    cr.scale(k, k);
    const cx = 58, cy = 40, rx = 18 + 11 * wool, ry = 12 + 6 * wool, pr = 6 + 4 * wool;
    cr.setSourceRGB(ink, ink, ink);
    for (const x of [cx - rx * 0.6, cx - rx * 0.25, cx + rx * 0.25, cx + rx * 0.6]) {
        const top = cy + ry - 4, half = 2.6;
        cr.newSubPath();
        cr.arc(x, top + half, half, Math.PI, 0);
        cr.arc(x, 78 - half, half, 0, Math.PI);
        cr.closePath();
        cr.fill();
    }
    ellipse(cr, cx - rx, cy - ry, rx * 2, ry * 2);
    for (let i = 0; i < 14; i++) {
        const t = i / 14 * 2 * Math.PI;
        ellipse(cr, cx + Math.cos(t) * rx - pr, cy + Math.sin(t) * ry - pr, pr * 2, pr * 2);
    }
    cr.setSourceRGB(1, 1, 1);
    cr.fill();
    const hx = cx - rx - pr * 0.55, hy = cy - 4;
    cr.setSourceRGB(0.25, 0.25, 0.25);
    ellipse(cr, hx + 4, hy - 9, 11, 6); cr.fill();
    ellipse(cr, hx - 9, hy - 11, 18, 22); cr.fill();
    cr.setSourceRGB(1, 1, 1);
    ellipse(cr, hx - 5.5, hy - 4, 4, 4); cr.fill();
    cr.$dispose();
}

function drawSpark(area, free, color, minutesToRed) {
    const [width, height] = area.get_surface_size();
    const cr = area.get_context();
    const used = free.slice(-180).map(v => 100 - v);
    if (used.length > 1) {
        const lo = Math.max(0, Math.min(...used) - 10);
        const span = Math.max(used.length, 30), ahead = minutesToRed ? Math.min(60, minutesToRed * 6) : 0;
        const x = i => width * i / (span + ahead), y = v => height - height * (v - lo) / (100 - lo);
        cr.setSourceRGBA(0.91, 0.3, 0.24, 0.35);
        cr.setLineWidth(1);
        cr.setDash([2, 3], 0);
        cr.moveTo(0, y(85)); cr.lineTo(width, y(85)); cr.stroke();
        cr.setDash([], 0);
        const start = span - used.length;
        cr.setSourceRGBA(color[0], color[1], color[2], 1);
        cr.setLineWidth(1.6);
        used.forEach((v, i) => i ? cr.lineTo(x(start + i), y(v)) : cr.moveTo(x(start + i), y(v)));
        cr.stroke();
        if (ahead) {
            cr.setSourceRGB(0.91, 0.3, 0.24);
            cr.setDash([3, 3], 0);
            cr.moveTo(x(span - 1), y(used[used.length - 1])); cr.lineTo(width, y(85)); cr.stroke();
        }
    }
    cr.$dispose();
}

function findCore() {
    const candidates = [GLib.getenv('BAA_CORE'),
        GLib.build_filenamev([GLib.get_home_dir(), 'Documents/baa/core/target/release/baa-core']),
        GLib.find_program_in_path('baa-core')];
    return candidates.find(p => p && GLib.file_test(p, GLib.FileTest.IS_EXECUTABLE)) ?? null;
}

export default class BaaExtension extends Extension {
    enable() {
        this._state = null;
        this._tab = 'memory';
        this._button = new PanelMenu.Button(0.5, 'Baa', false);
        this._label = new St.Label({text: '…', y_align: Clutter.ActorAlign.CENTER});
        // The top-bar item is built from the layout the core keeps (`settings.bar`), so Settings can reorder it.
        this._row = new St.BoxLayout({y_align: Clutter.ActorAlign.CENTER});
        this._meters = {ram: this._meter(), disk: this._meter(), gpu: this._meter()};
        this._pcts = {ram: this._label, disk: this._pctLabel(), gpu: this._pctLabel()};
        this._sections = {};
        for (const k of ['ram', 'disk', 'gpu']) this._sections[k] = new St.BoxLayout({y_align: Clutter.ActorAlign.CENTER, style: 'spacing: 4px;'});
        this._icon = new St.Label({text: '🐏', y_align: Clutter.ActorAlign.CENTER});
        this._layoutKey = '';
        this._layoutBar({bar: [{what: 'ram', show: 'both'}, {what: 'disk', show: 'both'}, {what: 'gpu', show: 'both'}], bar_icon: false});
        this._button.add_child(this._row);

        const item = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
        this._box = new St.BoxLayout({vertical: true, style_class: 'baa-popover', x_expand: true});
        const scroll = new St.ScrollView({style: 'width: 376px; max-height: 640px;', hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC, overlay_scrollbars: true, x_expand: true});
        scroll.set_child(this._box);
        item.add_child(scroll);
        this._button.menu.addMenuItem(item);
        this._button.menu.connect('open-state-changed', (_m, open) => open && this._render());
        Main.panel.addToStatusArea('baa', this._button);

        const core = findCore();
        if (!core) {
            this._box.add_child(new St.Label({text: 'baa-core is not built. Run: cd core && cargo build --release'}));
            return;
        }
        this._proc = Gio.Subprocess.new([core, 'watch', '--interval', '10'],
            Gio.SubprocessFlags.STDIN_PIPE | Gio.SubprocessFlags.STDOUT_PIPE);
        this._stdin = this._proc.get_stdin_pipe();
        this._reader = new Gio.DataInputStream({base_stream: this._proc.get_stdout_pipe()});
        this._read();
    }

    disable() {
        this._dead = true;
        if (this._tickId) GLib.source_remove(this._tickId);
        try { this._send('quit'); } catch (_e) { /* already gone */ }
        this._proc?.force_exit();
        this._proc = null;
        this._button?.destroy();
        this._button = null;
    }

    _layoutBar(settings) {
        const key = JSON.stringify([settings.bar, settings.bar_icon]);
        if (key === this._layoutKey) return;
        this._layoutKey = key;
        const detach = a => a.get_parent()?.remove_child(a);
        for (const a of [this._icon, ...Object.values(this._sections), ...Object.values(this._meters), ...Object.values(this._pcts)]) detach(a);
        if (settings.bar_icon) this._row.add_child(this._icon);
        let first = !settings.bar_icon;
        for (const {what, show} of settings.bar) {
            const section = this._sections[what];
            if (!section) continue;
            if (show !== 'percent') section.add_child(this._meters[what]);
            if (show !== 'bar') section.add_child(this._pcts[what]);
            section.set_style(`spacing: 4px; margin-left: ${first ? 0 : 9}px;`);
            this._row.add_child(section);
            first = false;
        }
    }

    _pctLabel() {
        return new St.Label({text: '', y_align: Clutter.ActorAlign.CENTER});
    }

    _meter() {
        const area = new St.DrawingArea({width: 9, height: 18, y_align: Clutter.ActorAlign.CENTER});
        area._frac = 0; area._color = [0.5, 0.5, 0.5];
        area.connect('repaint', () => {
            const cr = area.get_context(), [w, h] = area.get_surface_size();
            cr.setSourceRGBA(1, 1, 1, 0.18); cr.rectangle(0, 0, w, h); cr.fill();
            const fh = Math.max(2, Math.round(h * area._frac));
            cr.setSourceRGB(...area._color); cr.rectangle(0, h - fh, w, fh); cr.fill();
            cr.$dispose();
        });
        return area;
    }

    // used = 0..1 of the resource; free percent against the same warn/crit lines as RAM.
    _setMeter(name, used, freePct, settings) {
        const m = this._meters[name];
        this._sections[name].visible = used !== null;
        if (used === null) return;
        m._frac = Math.min(1, Math.max(0, used));
        m._color = freePct <= settings.crit ? COLORS.critical : freePct <= settings.warn ? COLORS.tight : [0.21, 0.52, 0.89];
        m.queue_repaint();
        if (name !== 'ram') {
            this._pcts[name].set_text(`${Math.round(freePct)}%`);
            const worried = freePct <= settings.warn;
            this._pcts[name].set_style(worried ? `color: ${hex(m._color)}; font-weight: bold;` : '');
        }
    }

    _send(line) {
        this._stdin?.write_all(`${line}\n`, null);
        this._stdin?.flush(null);
    }

    _read() {
        this._reader.read_line_async(GLib.PRIORITY_DEFAULT, null, (stream, res) => {
            if (this._dead) return;
            try {
                const [bytes] = stream.read_line_finish_utf8(res);
                if (bytes === null) return;
                const msg = JSON.parse(bytes);
                if (msg.type === 'state') {
                    this._state = msg;
                    const h = msg.health;
                    this._label.set_text(`${msg.free_pct}%`);
                    this._setMeter('ram', 1 - msg.free_pct / 100, msg.free_pct, msg.settings);
                    this._layoutBar(msg.settings);
                    const d = msg.disk, g = msg.gpus?.[0];
                    this._setMeter('disk', d?.total_bytes ? 1 - d.free_bytes / d.total_bytes : null, d?.total_bytes ? 100 * d.free_bytes / d.total_bytes : 100, msg.settings);
                    this._setMeter('gpu', g?.total_bytes ? 1 - g.free_bytes / g.total_bytes : null, g?.total_bytes ? 100 * g.free_bytes / g.total_bytes : 100, msg.settings);
                    const c = COLORS[h.id];
                    this._label.set_style(c && h.id !== 'ok' ? `color: ${hex(c)}; font-weight: bold;` : '');
                    if (this._button.menu.isOpen) this._render();
                } else if (msg.type === 'toast') {
                    this._toast = msg.text;
                    if (this._button.menu.isOpen) this._render();
                } else if (msg.type === 'notice') {
                    this._notify(msg);
                } else if (msg.type === 'sheared') {
                    if (!this._state?.settings?.muted) this._baa();
                }
            } catch (e) { logError(e); }
            this._read();
        });
    }

    // Same desktop notification the tray used: a button on it sends its command back to the core.
    _notify(notice) {
        const icon = GLib.build_filenamev([GLib.get_home_dir(), 'Documents/baa/icon/icon_1024.png']);
        const body = [notice.subtitle, notice.body].filter(Boolean).join('\n');
        const argv = ['notify-send', '-a', 'Baa', '-i', icon, notice.title, body];
        const action = notice.action;
        if (notice.button && action) argv.splice(1, 0, `--action=do=${notice.button}`, '--wait');
        try {
            const proc = Gio.Subprocess.new(argv, Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_SILENCE);
            proc.communicate_utf8_async(null, null, (p, res) => {
                try {
                    const [, out] = p.communicate_utf8_finish(res);
                    if (!this._dead && action && out?.trim() === 'do') this._send(`${action.kind} ${action.id}`);
                } catch (_e) { /* notification closed */ }
            });
        } catch (e) { logError(e); }
    }

    _baa() {
        const wav = GLib.build_filenamev([GLib.get_home_dir(), 'Documents/baa/sounds/baa.wav']);
        for (const player of ['pw-play', 'paplay', 'aplay']) {
            if (GLib.find_program_in_path(player) && GLib.file_test(wav, GLib.FileTest.EXISTS)) {
                try { Gio.Subprocess.new([player, wav], Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_SILENCE); } catch (_e) { /* no sound */ }
                return;
            }
        }
    }

    // Every label wraps, so a long line (a headline, a worktree path) can never make the popover wider.
    _text(text, cls, extra = {}) {
        const label = new St.Label({text, style_class: cls, y_align: Clutter.ActorAlign.CENTER, ...extra});
        label.clutter_text.set({line_wrap: true, line_wrap_mode: Pango.WrapMode.WORD_CHAR, ellipsize: Pango.EllipsizeMode.NONE});
        return label;
    }

    _render() {
        const st = this._state;
        if (this._tickId) { GLib.source_remove(this._tickId); this._tickId = 0; }
        this._box.destroy_all_children();
        if (!st) { this._box.add_child(this._text('starting…', 'baa-dim')); return; }
        if (this._tab === 'settings') { this._renderSettings(st); this._renderFooter(st); return; }
        const tabs = new St.BoxLayout({style_class: 'baa-tabs', x_align: Clutter.ActorAlign.CENTER, style: 'margin-bottom: 10px;'});
        const tabList = [['memory', 'Memory'], ['disk', 'Disk']];
        if (st.gpus?.length) tabList.push(['gpu', 'GPU']);
        if (this._tab === 'gpu' && !st.gpus?.length) this._tab = 'memory';
        for (const [id, title] of tabList) {
            const tab = new St.Button({label: title, style_class: 'baa-tab' + (this._tab === id ? ' baa-tab-on' : ''), can_focus: true});
            tab.connect('clicked', () => {
                this._tab = id;
                this._render();
            });
            tabs.add_child(tab);
        }
        this._box.add_child(tabs);
        if (this._tab === 'disk') this._renderDisk(st);
        else if (this._tab === 'gpu') this._renderGpuTab(st);
        else this._renderMemory(st);
        this._renderFooter(st);
    }

    _renderSettings(st) {
        const NAMES = {ram: 'Memory', disk: 'Disk', gpu: 'GPU'};
        const MODES = ['both', 'bar', 'percent', 'off'];
        const MODE_NAMES = {both: 'Bar + number', bar: 'Bar only', percent: 'Number only', off: 'Hidden'};
        const head = new St.BoxLayout({style: 'spacing: 8px;'});
        const back = new St.Button({label: '← Back', style_class: 'baa-dim', can_focus: true});
        back.connect('clicked', () => { this._tab = 'memory'; this._render(); });
        head.add_child(back);
        head.add_child(this._text('Top bar', 'baa-title', {x_expand: true, x_align: Clutter.ActorAlign.CENTER}));
        this._box.add_child(head);
        this._box.add_child(this._text('Pick what the item in the panel shows, and in what order.', 'baa-dim', {style: 'margin-top: 6px;'}));

        const rows = st.settings.bar.map(x => ({...x}));
        for (const w of ['ram', 'disk', 'gpu']) if (!rows.some(r => r.what === w)) rows.push({what: w, show: 'off'});
        const apply = list => {
            const spec = list.filter(r => r.show !== 'off').map(r => `${r.what}:${r.show}`).join(',');
            if (spec) this._send(`set bar ${spec}`);   // never send an empty bar
        };
        const small = (label, onClick, enabled = true) => {
            const b = new St.Button({label, style_class: 'baa-small-btn', can_focus: true, y_align: Clutter.ActorAlign.CENTER, style: 'min-width: 0; padding: 3px 8px;'});
            if (!enabled) b.add_style_pseudo_class('disabled');
            b.reactive = enabled;
            b.connect('clicked', onClick);
            return b;
        };
        rows.forEach((r, i) => {
            const line = new St.BoxLayout({style: 'spacing: 6px; margin-top: 8px;'});
            const note = r.what === 'gpu' && !st.gpus?.length ? ' (none found)' : '';
            line.add_child(this._text(NAMES[r.what] + note, 'baa-title', {x_expand: true, style: 'font-weight: normal; font-size: 12px;'}));
            line.add_child(small('▲', () => { [rows[i - 1], rows[i]] = [rows[i], rows[i - 1]]; apply(rows); }, i > 0));
            line.add_child(small('▼', () => { [rows[i + 1], rows[i]] = [rows[i], rows[i + 1]]; apply(rows); }, i < rows.length - 1));
            line.add_child(small(MODE_NAMES[r.show], () => { r.show = MODES[(MODES.indexOf(r.show) + 1) % MODES.length]; apply(rows); }));
            this._box.add_child(line);
        });
        const icon = new St.BoxLayout({style: 'spacing: 6px; margin-top: 12px;'});
        icon.add_child(this._text('Little sheep in front', 'baa-title', {x_expand: true, style: 'font-weight: normal; font-size: 12px;'}));
        icon.add_child(small(st.settings.bar_icon ? 'On' : 'Off', () => this._send(`set bar-icon ${st.settings.bar_icon ? 'off' : 'on'}`)));
        this._box.add_child(icon);
        this._box.add_child(this._text('Or describe it, and your own Claude sets it up (only this sentence is sent):', 'baa-dim', {style: 'margin-top: 14px;'}));
        const entry = new St.Entry({hint_text: 'e.g. just memory and disk, numbers only', can_focus: true, style: 'margin-top: 4px;', x_expand: true});
        entry.clutter_text.connect('activate', () => {
            const text = entry.get_text().trim();
            if (text) { this._send(`bar-ask ${text}`); entry.set_text(''); }
        });
        entry.connect('button-press-event', () => { entry.grab_key_focus(); return Clutter.EVENT_PROPAGATE; });
        this._box.add_child(entry);
        this._box.add_child(this._text('Memory, disk and GPU turn amber and red at the same lines. Hidden items keep their warnings.', 'baa-tiny', {style: 'margin-top: 12px;'}));
    }

    _renderMemory(st) {
        const h = st.health, color = COLORS[h.id];

        // header: the sheep is the gauge
        const top = new St.BoxLayout({style: 'spacing: 14px;'});
        const sheep = new St.DrawingArea({width: 86, height: 68});
        sheep.connect('repaint', a => drawSheep(a, woolFor(st.free_pct)));
        top.add_child(sheep);
        const text = new St.BoxLayout({vertical: true, y_align: Clutter.ActorAlign.CENTER, x_expand: true});
        const big = new St.BoxLayout();
        big.add_child(this._text(`${st.free_pct}`, 'baa-big'));
        big.add_child(this._text(' % RAM free', 'baa-dim'));
        text.add_child(big);
        text.add_child(this._text(`● ${h.title}`, 'baa-title', {style: `color: ${hex(color)};`}));
        text.add_child(this._text(h.line, 'baa-dim'));
        top.add_child(text);
        this._box.add_child(top);

        const spark = new St.DrawingArea({height: 30, x_expand: true, style: 'margin-top: 8px;'});
        spark.connect('repaint', a => drawSpark(a, st.spark, color, st.minutes_to_red));
        this._box.add_child(spark);
        const swap = (st.memory?.swap_used_bytes ?? 0) / 1073741824;
        this._box.add_child(this._text(`last ${Math.max(1, Math.floor(st.spark.length / 6))} min · swap ${swap.toFixed(1)} GB`, 'baa-tiny', {x_align: Clutter.ActorAlign.END}));

        // shear card
        if (st.findings.length) {
            const card = new St.BoxLayout({style_class: 'baa-card', style: 'margin-top: 10px; spacing: 8px;'});
            const info = new St.BoxLayout({vertical: true, x_expand: true});
            info.add_child(this._text(size(st.freeable_bytes), 'baa-big', {style: 'font-size: 22px;'}));
            info.add_child(this._text(`of wool to shear · ${st.findings.length} leftover${st.findings.length === 1 ? '' : 's'}`, 'baa-dim'));
            card.add_child(info);
            const busy = st.busy.length > 0;
            const btn = new St.Button({label: busy ? 'Shearing…' : '✂️  Shear', style_class: 'baa-shear', reactive: !busy, can_focus: true, y_align: Clutter.ActorAlign.CENTER});
            btn.connect('clicked', () => this._send('free-all'));
            card.add_child(btn);
            this._box.add_child(card);
        }

        // using the most
        this._box.add_child(this._text('USING THE MOST', 'baa-section', {style: 'margin-top: 12px;'}));
        const apps = st.apps.slice(0, 5), topBytes = apps[0]?.bytes ?? 1;
        for (const app of apps) {
            const row = new St.BoxLayout({style: 'spacing: 8px; margin-top: 4px;'});
            const name = new St.BoxLayout({vertical: true, width: 128});
            name.add_child(this._text(app.name, 'baa-title', {style: 'font-weight: normal; font-size: 12px;'}));
            if (app.what) name.add_child(this._text(app.what, 'baa-tiny', {style: 'font-size: 10px;'}));
            row.add_child(name);
            const bar = new St.Widget({style_class: 'baa-bar', x_expand: true, y_align: Clutter.ActorAlign.CENTER, layout_manager: new Clutter.BinLayout()});
            const fill = new St.Widget({style_class: 'baa-bar-fill', x_align: Clutter.ActorAlign.START, style: `background-color: ${hex(color)};`});
            fill.x_expand = true;
            bar.connect('notify::allocation', () => fill.set_width(Math.max(4, bar.width * app.bytes / topBytes)));
            bar.add_child(fill);
            row.add_child(bar);
            row.add_child(this._text(`${(app.bytes / 1073741824).toFixed(1)} GB`, 'baa-dim', {width: 52, style: 'text-align: right;'}));
            this._box.add_child(row);
        }

    }

    _renderGpuTab(st) {
        for (const gpu of st.gpus) {
            const pct = gpu.total_bytes ? 100 * gpu.free_bytes / gpu.total_bytes : 100;
            const level = pct < st.settings.crit ? 'critical' : pct < st.settings.warn ? 'tight' : 'ok';
            const color = COLORS[level];
            const used = gpu.total_bytes - gpu.free_bytes;
            const head = new St.BoxLayout({y_align: Clutter.ActorAlign.END});
            head.add_child(this._text(`${Math.round(pct)}`, 'baa-big'));
            head.add_child(this._text('% VRAM free', 'baa-dim', {x_expand: true}));
            head.add_child(this._text(`${gpu.utilization}% busy`, 'baa-dim'));
            this._box.add_child(head);
            this._box.add_child(this._bar(used / gpu.total_bytes, color, 'margin-top: 6px;'));
            const info = new St.BoxLayout({style: 'margin-top: 4px;'});
            info.add_child(this._text(gpu.name, 'baa-dim', {x_expand: true}));
            info.add_child(this._text(`${size(used)} used of ${size(gpu.total_bytes)}`, 'baa-dim'));
            this._box.add_child(info);
            const hist = gpu.spark ?? [];
            const spark = new St.DrawingArea({height: 30, x_expand: true, style: 'margin-top: 8px;'});
            spark.connect('repaint', a => drawSpark(a, hist, color, null));
            this._box.add_child(spark);
            this._box.add_child(this._text(`last ${Math.max(1, Math.floor(hist.length / 6))} min`, 'baa-tiny', {x_align: Clutter.ActorAlign.END}));
            const sec = new St.BoxLayout({style: 'margin-top: 12px;'});
            sec.add_child(this._text('USING THE MOST', 'baa-section', {x_expand: true}));
            this._box.add_child(sec);
            if (!gpu.processes.length) this._box.add_child(this._text('nothing is using it right now', 'baa-dim', {style: 'margin-top: 4px;'}));
            const top = gpu.processes[0]?.used_bytes ?? 1;
            for (const p of gpu.processes.slice(0, 8)) {
                const row = new St.BoxLayout({style: 'spacing: 8px; margin-top: 4px;'});
                row.add_child(this._text(String(p.name).split(' ')[0], 'baa-title', {style: 'font-weight: normal; font-size: 12px;', width: 128}));
                row.add_child(this._bar(p.used_bytes / top, color));
                row.add_child(this._text(size(p.used_bytes), 'baa-dim', {width: 60, style: 'text-align: right;'}));
                this._box.add_child(row);
            }
        }
    }

    _bar(fraction, color, style = '') {
        const bar = new St.Widget({style_class: 'baa-bar', x_expand: true, style, layout_manager: new Clutter.BinLayout()});
        const fill = new St.Widget({style_class: 'baa-bar-fill', x_align: Clutter.ActorAlign.START, x_expand: true, style: `background-color: ${hex(color)};`});
        bar.connect('notify::allocation', () => fill.set_width(Math.max(4, bar.width * Math.min(1, fraction))));
        bar.add_child(fill);
        return bar;
    }

    // What is using the disk: a stacked bar that works closed, and a ranked list that opens
    // folders one level at a time. Nothing is measured until the user asks.
    _usageSection(st, d) {
        const u = st.usage, v = u.view;
        const open = !!this._usageOpen;
        const head = new St.Button({can_focus: true, x_expand: true, style: 'margin-top: 12px;'});
        const hrow = new St.BoxLayout();
        hrow.add_child(this._text(`${open ? '▾' : '▸'} WHAT'S USING IT`, 'baa-section', {x_expand: true}));
        if (v) hrow.add_child(this._text(`${v.home ? 'home folder' : '~/' + v.name} · ${size(v.total_bytes)}`, 'baa-section'));
        head.set_child(hrow);
        head.connect('clicked', () => { this._usageOpen = !open; this._render(); });
        this._box.add_child(head);

        // Segments: the biggest rows, the rest of the folder, and (at home) the rest of the disk and free space.
        const segs = [];
        if (v) {
            v.entries.forEach((e, i) => segs.push({name: e.name, bytes: e.bytes, color: USAGE_COLORS[i]}));
            if (v.other_bytes) segs.push({name: `${v.other_count} more`, bytes: v.other_bytes, color: '#7f8c8d'});
            if (v.home && v.disk_total) {
                const outside = Math.max(0, v.disk_total - v.disk_free - v.total_bytes);
                if (outside) segs.push({name: 'outside home', bytes: outside, color: '#4a4f57'});
                segs.push({name: 'free', bytes: v.disk_free, color: 'rgba(255,255,255,0.10)'});
            }
        }
        const whole = segs.reduce((a, x) => a + x.bytes, 0);
        if (v && whole) {
            const bar = new St.BoxLayout({style: 'height: 12px; border-radius: 6px; margin-top: 6px; background-color: rgba(255,255,255,0.06);', x_expand: true, clip_to_allocation: true});
            const parts = segs.map(x => {
                const w = new St.Widget({style: `background-color: ${x.color};`});
                bar.add_child(w);
                return [w, x.bytes / whole];
            });
            bar.connect('notify::allocation', () => { for (const [w, f] of parts) w.set_size(Math.max(f > 0 ? 2 : 0, Math.round(bar.width * f)), 12); });
            this._box.add_child(bar);
        }
        if (!open) return;

        if (!v) {
            const box = new St.BoxLayout({vertical: true, x_align: Clutter.ActorAlign.CENTER, style: 'margin-top: 8px;'});
            box.add_child(this._text(u.scanning ? '📊 measuring your home folder…' : 'which folders take the most room?', 'baa-title', {x_align: Clutter.ActorAlign.CENTER, style: 'font-weight: normal; font-size: 12px;'}));
            if (!u.scanning) {
                const go = new St.Button({label: '📊 Measure', style_class: 'baa-small-btn', can_focus: true, x_align: Clutter.ActorAlign.CENTER, style: 'margin-top: 8px;'});
                go.connect('clicked', () => this._send('usage'));
                box.add_child(go);
                box.add_child(this._text('runs only when you ask, at low priority', 'baa-tiny', {x_align: Clutter.ActorAlign.CENTER}));
            }
            this._box.add_child(box);
            return;
        }
        const nav = new St.BoxLayout({style: 'margin-top: 6px; spacing: 8px;'});
        if (u.can_up) {
            const up = new St.Button({label: '← up', style_class: 'baa-tiny', can_focus: true, reactive: !u.scanning});
            up.connect('clicked', () => this._send('usage-up'));
            nav.add_child(up);
        }
        nav.add_child(this._text(u.scanning ? '↻ measuring…' : `measured ${ago(Math.max(0, Date.now() / 1000 - u.at))}`, 'baa-tiny', {x_expand: true}));
        if (!u.scanning) {
            const again = new St.Button({label: '↻ Again', style_class: 'baa-tiny', can_focus: true});
            again.connect('clicked', () => this._send(v.home ? 'usage' : 'usage-up'));
            if (v.home) nav.add_child(again);
        }
        this._box.add_child(nav);
        v.entries.forEach((e, i) => {
            const row = new St.BoxLayout({style: 'spacing: 8px;'});
            row.add_child(new St.Widget({style: `width: 8px; height: 8px; border-radius: 2px; background-color: ${USAGE_COLORS[i]};`, y_align: Clutter.ActorAlign.CENTER}));
            row.add_child(this._text(e.name + (e.dir ? ' ›' : ''), 'baa-title', {style: 'font-weight: normal; font-size: 12px;', x_expand: true}));
            row.add_child(this._text(size(e.bytes), 'baa-dim'));
            const b = new St.Button({can_focus: true, x_expand: true, reactive: e.dir && !u.scanning, style: 'margin-top: 3px;'});
            b.set_child(row);
            b.connect('clicked', () => this._send(`usage-in ${i}`));
            this._box.add_child(b);
        });
        if (v.other_count) this._box.add_child(this._text(`+${v.other_count} smaller · ${size(v.other_bytes)}`, 'baa-tiny', {style: 'margin-top: 3px;'}));
    }

    _renderDisk(st) {
        const d = st.disk;
        const head = new St.BoxLayout({y_align: Clutter.ActorAlign.END});
        head.add_child(this._text(d.total_bytes ? (d.free_bytes / 1e9).toFixed(1) : '…', 'baa-big'));
        head.add_child(this._text(' GB free', 'baa-dim', {x_expand: true}));
        if (d.total_bytes) head.add_child(this._text(`of ${size(d.total_bytes)}`, 'baa-dim'));
        this._box.add_child(head);
        if (d.total_bytes) this._box.add_child(this._bar(1 - d.free_bytes / d.total_bytes, d.low ? COLORS.critical : [0.21, 0.52, 0.89], 'margin-top: 6px;'));

        const busy = new Set(st.busy);
        const junk = d.junk.filter(j => !j.review), review = d.junk.filter(j => j.review);
        this._usageSection(st, d);
        this._scanStatus(d);
        if (!d.scanned) {
            // Nothing to show yet: say what is happening instead of an empty tab.
            const box = new St.BoxLayout({vertical: true, x_align: Clutter.ActorAlign.CENTER, style: 'margin-top: 16px; margin-bottom: 8px;'});
            box.add_child(this._text(d.scanning ? '🔍 scanning your disk…' : '🔍 your disk hasn\'t been scanned yet', 'baa-title', {x_align: Clutter.ActorAlign.CENTER}));
            const usual = d.last_scan_secs ? `last time it took ${Math.round(d.last_scan_secs)} s` : 'the first one usually takes under a minute';
            box.add_child(this._text(d.scanning ? usual : 'scans only run when you ask', 'baa-dim', {x_align: Clutter.ActorAlign.CENTER}));
            box.add_child(this._text('looking for caches, old builds and what agents left behind', 'baa-tiny', {x_align: Clutter.ActorAlign.CENTER}));
            if (!d.scanning) {
                const go = new St.Button({label: '🔍 Scan disk', style_class: 'baa-small-btn', can_focus: true, x_align: Clutter.ActorAlign.CENTER, style: 'margin-top: 10px;'});
                go.connect('clicked', () => this._send('disk-scan'));
                box.add_child(go);
            }
            this._box.add_child(box);
        } else if (!junk.length && !review.length) this._box.add_child(this._text('✨ nothing to clean up', 'baa-title', {style: 'margin-top: 12px;'}));
        if (junk.length) {
            const sec = new St.BoxLayout({style: 'margin-top: 12px;'});
            sec.add_child(this._text('DEV JUNK', 'baa-section', {x_expand: true}));
            sec.add_child(this._text(`${size(junk.reduce((a, j) => a + j.bytes, 0))} you can clear`, 'baa-section'));
            this._box.add_child(sec);
            for (const j of junk.slice(0, 6)) this._junkRow(j, busy);
        }
        if (review.length) {
            const sec = new St.BoxLayout({style: 'margin-top: 12px;'});
            sec.add_child(this._text('LEFT BY AGENTS', 'baa-section', {x_expand: true}));
            sec.add_child(this._text('check each one', 'baa-section'));
            this._box.add_child(sec);
            for (const j of review.slice(0, 6)) this._junkRow(j, busy);
            if (review.length > 6) this._box.add_child(this._text(`+${review.length - 6} more in the window`, 'baa-tiny'));
        }
        // find more space
        const ai = st.ai, working = ai.measuring || ai.asking;
        if (st.verdicts) {
            const safe = st.verdicts.filter(v => v.verdict === 'safe').slice(0, 5);
            this._box.add_child(this._text('✨ Safe to delete', 'baa-section', {style: 'margin-top: 12px;'}));
            for (const v of safe) {
                const row = new St.BoxLayout({style: 'margin-top: 3px;'});
                row.add_child(this._text(v.name, 'baa-title', {style: 'font-weight: normal; font-size: 12px;', x_expand: true}));
                row.add_child(this._text(size(v.bytes), 'baa-dim'));
                this._box.add_child(row);
            }
            if (!safe.length) this._box.add_child(this._text("nothing that's clearly safe", 'baa-dim'));
        } else if (st.space && !ai.asking) {
            this._box.add_child(this._text('Biggest folders', 'baa-section', {style: 'margin-top: 12px;'}));
            for (const f of st.space.slice(0, 5)) {
                const row = new St.BoxLayout({style: 'margin-top: 3px;'});
                row.add_child(this._text(f.path.replace(d.path + '/', '').replaceAll('/', ' › '), 'baa-title', {style: 'font-weight: normal; font-size: 12px;', x_expand: true}));
                row.add_child(this._text(size(f.bytes), 'baa-dim'));
                this._box.add_child(row);
            }
        } else {
            const label = ai.asking ? `asking ${ai.cli ?? 'AI'} what's safe…` : ai.measuring ? 'measuring your folders…' : '✨  Find more space';
            const btn = new St.Button({label, style_class: 'baa-card', reactive: !working, can_focus: true, x_expand: true, style: 'margin-top: 12px; text-align: center;'});
            btn.connect('clicked', () => this._send('space'));
            this._box.add_child(btn);
            if (ai.cli && !working) this._box.add_child(this._text(`only folder names + sizes go to ${ai.cli} · it never deletes`, 'baa-tiny', {x_align: Clutter.ActorAlign.CENTER}));
        }
    }

    // One line under the header: how fresh the list is, or that a refresh is running.
    _scanStatus(d) {
        if (!d.scanned) return;
        const secs = d.scanned_at ? Math.max(0, Date.now() / 1000 - d.scanned_at) : 0;
        const row = new St.BoxLayout({style: 'margin-top: 6px; spacing: 8px;'});
        if (d.scanning) {
            row.add_child(this._text(`↻ refreshing…${d.cached ? ' · this list is from ' + ago(secs) + ', buttons wait for the new one' : ''}`, 'baa-tiny', {x_expand: true}));
        } else {
            row.add_child(this._text(`scanned ${ago(secs)}${d.cached ? ' · buttons unlock after a rescan' : ''}`, 'baa-tiny', {x_expand: true}));
            const again = new St.Button({label: '↻ Rescan', style_class: 'baa-tiny', can_focus: true});
            again.connect('clicked', () => this._send('disk-scan'));
            row.add_child(again);
        }
        this._box.add_child(row);
    }

    _junkRow(j, busy) {
        const row = new St.BoxLayout({style: 'spacing: 10px; margin-top: 6px;'});
        row.add_child(this._text(j.icon, 'baa-title'));
        const text = new St.BoxLayout({vertical: true, x_expand: true});
        text.add_child(this._text(j.title, 'baa-title', {style: 'font-weight: normal; font-size: 12px;'}));
        const detail = this._text(j.blocked_by ?? j.detail, 'baa-dim', {style: j.blocked_by ? 'color: #f39c12;' : ''});
        detail.clutter_text.line_wrap = true;
        text.add_child(detail);
        row.add_child(text);
        const trashes = j.fix && typeof j.fix === 'object' && 'trash' in j.fix;
        const verb = trashes ? 'Trash' : j.review ? 'Remove' : 'Clear';
        const working = busy.has(j.id), blocked = !!j.blocked_by || this._state?.disk?.cached;
        const btn = new St.Button({label: working ? 'Working…' : `${verb} ${size(j.bytes)}`, style_class: 'baa-small-btn', reactive: !working && !blocked, can_focus: true, y_align: Clutter.ActorAlign.CENTER});
        if (working || blocked) btn.add_style_pseudo_class('disabled');
        btn.connect('clicked', () => this._send(`clean ${j.id}`));
        row.add_child(btn);
        this._box.add_child(row);
    }

    _renderFooter(st) {
        if (this._toast) this._box.add_child(this._text(`✓ ${this._toast}`, 'baa-dim', {style: 'color: #2ecc71; margin-top: 8px;'}));
        const foot = new St.BoxLayout({style: 'margin-top: 12px; spacing: 8px;'});
        const sc = st.score;
        foot.add_child(this._text(sc.all > 0 ? `🐑 baa'd ${size(sc.today)} today · ${size(sc.all)} all time` : '🐑 nothing baa\'d yet', 'baa-dim', {x_expand: true}));
        const gear = new St.Button({label: this._tab === 'settings' ? '' : '⚙ Top bar', style_class: 'baa-dim', can_focus: true});
        gear.connect('clicked', () => { this._tab = 'settings'; this._render(); });
        if (this._tab !== 'settings') foot.add_child(gear);
        const more = new St.Button({label: 'Open window', style_class: 'baa-dim', can_focus: true});
        more.connect('clicked', () => {
            this._button.menu.close();
            GLib.spawn_command_line_async(GLib.build_filenamev([GLib.get_home_dir(), '.local/share/baa-linux/start']) + ' --show');
        });
        foot.add_child(more);
        this._box.add_child(foot);
    }
}
