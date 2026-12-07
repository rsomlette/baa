// Baa popover for GNOME Shell. Draws what `baa-core watch` sends; decides nothing.
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import St from 'gi://St';
import Clutter from 'gi://Clutter';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

const COLORS = {ok: [0.18, 0.8, 0.44], falling: [0.95, 0.61, 0.07], tight: [0.9, 0.72, 0], critical: [0.91, 0.3, 0.24]};
const hex = c => '#' + c.map(v => Math.round(v * 255).toString(16).padStart(2, '0')).join('');
const size = b => b >= 1073741824 ? `${(b / 1073741824).toFixed(1)} GB` : `${Math.floor(b / 1048576)} MB`;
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
        this._button = new PanelMenu.Button(0.5, 'Baa', false);
        this._label = new St.Label({text: '🐏', y_align: Clutter.ActorAlign.CENTER});
        this._button.add_child(this._label);

        const item = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
        this._box = new St.BoxLayout({vertical: true, style_class: 'baa-popover', x_expand: true});
        item.add_child(this._box);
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
        try { this._send('quit'); } catch (_e) { /* already gone */ }
        this._proc?.force_exit();
        this._proc = null;
        this._button?.destroy();
        this._button = null;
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
                    this._label.set_text(h.id === 'ok' ? `🐏 ${msg.free_pct}%` : `${h.dot} ${msg.free_pct}%`);
                    if (this._button.menu.isOpen) this._render();
                } else if (msg.type === 'toast') {
                    this._toast = msg.text;
                    if (this._button.menu.isOpen) this._render();
                }
            } catch (e) { logError(e); }
            this._read();
        });
    }

    _text(text, cls, extra = {}) {
        return new St.Label({text, style_class: cls, y_align: Clutter.ActorAlign.CENTER, ...extra});
    }

    _render() {
        const st = this._state;
        this._box.destroy_all_children();
        if (!st) { this._box.add_child(this._text('starting…', 'baa-dim')); return; }
        const h = st.health, color = COLORS[h.id];

        // header: the sheep is the gauge
        const top = new St.BoxLayout({style: 'spacing: 14px;'});
        const sheep = new St.DrawingArea({width: 86, height: 68});
        sheep.connect('repaint', a => drawSheep(a, woolFor(st.free_pct)));
        top.add_child(sheep);
        const text = new St.BoxLayout({vertical: true, y_align: Clutter.ActorAlign.CENTER});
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
            bar.connect('notify::allocation', () => fill.set_width(Math.max(4, bar.width * app.bytes / topBytes)));
            bar.add_child(fill);
            row.add_child(bar);
            row.add_child(this._text(`${(app.bytes / 1073741824).toFixed(1)} GB`, 'baa-dim', {width: 52, style: 'text-align: right;'}));
            this._box.add_child(row);
        }

        if (this._toast) this._box.add_child(this._text(`✓ ${this._toast}`, 'baa-dim', {style: 'color: #2ecc71; margin-top: 8px;'}));
        const foot = new St.BoxLayout({style: 'margin-top: 12px; spacing: 8px;'});
        const sc = st.score;
        foot.add_child(this._text(sc.all > 0 ? `🐑 baa'd ${size(sc.today)} today · ${size(sc.all)} all time` : '🐑 nothing baa\'d yet', 'baa-dim', {x_expand: true}));
        const more = new St.Button({label: 'Open window', style_class: 'baa-dim', can_focus: true});
        more.connect('clicked', () => {
            this._button.menu.close();
            GLib.spawn_command_line_async(GLib.build_filenamev([GLib.get_home_dir(), '.local/share/baa-linux/start']) + ' --show');
        });
        foot.add_child(more);
        this._box.add_child(foot);
    }
}
