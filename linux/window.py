"""The Baa window: the Mac app's Memory and Disk tabs, drawn with GTK from the core's state.
Nothing here decides anything. It shows what `baa-core watch` sends and forwards button presses."""
import math
import time
import gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk, GLib, Gdk, Pango  # noqa: E402

COLORS = {'ok': '#2ecc71', 'falling': '#f39c12', 'tight': '#e6b800', 'critical': '#e74c3c'}


def size(nbytes):
    """Same wording as the Mac app: GB with a decimal, MB without."""
    if nbytes >= 1073741824:
        return f'{nbytes / 1073741824:.1f} GB'
    return f'{int(nbytes / 1048576)} MB'


def ago(secs):
    if secs < 90:
        return 'just now'
    if secs < 5400:
        return f'{round(secs / 60)} min ago'
    if secs < 172800:
        return f'{round(secs / 3600)} h ago'
    return f'{round(secs / 86400)} days ago'


def esc(text):
    return GLib.markup_escape_text(str(text))


def label(markup, small=False, dim=False, bold=False, wrap=True, xalign=0.0):
    widget = Gtk.Label()
    text = esc(markup) if not markup.startswith('<') else markup
    if bold:
        text = f'<b>{text}</b>'
    if small:
        text = f'<small>{text}</small>'
    widget.set_markup(text)
    widget.set_xalign(xalign)
    widget.set_line_wrap(wrap)
    if wrap:
        widget.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
        widget.set_width_chars(1)
        widget.set_max_width_chars(40)
    else:
        widget.set_ellipsize(Pango.EllipsizeMode.END)
    if dim:
        widget.get_style_context().add_class('dim-label')
    return widget


def section(title, trailing=None):
    box = Gtk.Box(spacing=6)
    box.pack_start(label(f'<small><b>{esc(title)}</b></small>', dim=True), False, False, 0)
    if trailing:
        box.pack_end(label(f'<small><b>{esc(trailing)}</b></small>', dim=True), False, False, 0)
    return box


def wool_for(free):
    """Same curve as the Mac app: bare under 10% free, full fleece at 70% and up."""
    return min(1.0, max(0.0, (70 - free) / 60))


def _ellipse(cr, x, y, w, h):
    cr.save()
    cr.translate(x + w / 2, y + h / 2)
    cr.scale(w / 2, h / 2)
    cr.new_sub_path()
    cr.arc(0, 0, 1, 0, 2 * math.pi)
    cr.restore()


class Sheep(Gtk.DrawingArea):
    """The gauge. More free RAM, more wool. Drawn from the same shapes as the Mac app's Sheep."""

    def __init__(self):
        super().__init__()
        self.set_size_request(86, 68)
        self.wool, self.target, self.burst_t, self.tick = 0.0, 0.0, 0.0, None
        self.connect('draw', self.draw)

    def set_wool(self, wool):
        self.target = wool
        self._run()

    def burst(self):
        self.burst_t = 0.001
        self._run()

    def _run(self):
        if self.tick is None:
            self.tick = GLib.timeout_add(16, self._step)

    def _step(self):
        self.wool += (self.target - self.wool) * 0.2
        if abs(self.target - self.wool) < 0.004:
            self.wool = self.target
        if self.burst_t:
            self.burst_t += 0.016 / 1.1
            if self.burst_t >= 1:
                self.burst_t = 0
        self.queue_draw()
        if self.wool == self.target and not self.burst_t:
            self.tick = None
            return False
        return True

    def draw(self, widget, cr):
        width, height = self.get_allocated_width(), self.get_allocated_height()
        fg = widget.get_style_context().get_color(Gtk.StateFlags.NORMAL)
        dark = (fg.red + fg.green + fg.blue) / 3 > 0.5
        ink = 0.5 if dark else 0.22
        w = self.wool
        k = min(width / 100, height / 80)
        cr.translate((width - 100 * k) / 2, (height - 80 * k) / 2)
        cr.scale(k, k)
        cx, cy, rx, ry, pr = 58.0, 40.0, 18 + 11 * w, 12 + 6 * w, 6 + 4 * w
        cr.set_source_rgb(ink, ink, ink)
        for x in (cx - rx * 0.6, cx - rx * 0.25, cx + rx * 0.25, cx + rx * 0.6):
            top, bottom, half = cy + ry - 4, 78, 2.6
            cr.new_sub_path()
            cr.arc(x, top + half, half, math.pi, 0)
            cr.arc(x, bottom - half, half, 0, math.pi)
            cr.close_path()
            cr.fill()
        # wool: a ring of puffs around an ellipse
        _ellipse(cr, cx - rx, cy - ry, rx * 2, ry * 2)
        for i in range(14):
            t = i / 14 * 2 * math.pi
            px, py = cx + math.cos(t) * rx, cy + math.sin(t) * ry
            _ellipse(cr, px - pr, py - pr, pr * 2, pr * 2)
        cr.set_source_rgb(1, 1, 1)
        cr.fill_preserve()
        cr.set_source_rgba(ink, ink, ink, 0.18)
        cr.set_line_width(1.2)
        cr.stroke()
        _ellipse(cr, cx - rx + 1, cy - ry + 1, rx * 2 - 2, ry * 2 - 2)
        cr.set_source_rgb(1, 1, 1)
        cr.fill()
        # head, sticking out the front of the wool
        hx, hy = cx - rx - pr * 0.55, cy - 4
        cr.set_source_rgb(ink, ink, ink)
        _ellipse(cr, hx + 4, hy - 9, 11, 6)
        cr.fill()
        _ellipse(cr, hx - 9, hy - 11, 18, 22)
        cr.fill()
        cr.set_source_rgb(1, 1, 1)
        _ellipse(cr, hx - 5.5, hy - 4, 4, 4)
        cr.fill()
        if self.burst_t:
            p = self.burst_t
            for i in range(9):
                a = i / 9 * 2 * math.pi + 0.3
                size_ = 9 + (i % 3) * 3
                cr.set_source_rgba(1, 1, 1, 1 - p)
                _ellipse(cr, cx + math.cos(a) * 54 * p - size_ / 2, cy + math.sin(a) * 40 * p - 18 * p * p - size_ / 2, size_, size_)
                cr.fill_preserve()
                cr.set_source_rgba(ink, ink, ink, 0.15 * (1 - p))
                cr.set_line_width(1)
                cr.stroke()
        return False


class Spark(Gtk.DrawingArea):
    """RAM used over the last half hour, with a dotted line toward red when it is falling."""

    def __init__(self):
        super().__init__()
        self.set_size_request(-1, 30)
        self.values, self.color, self.minutes_to_red = [], COLORS['ok'], None
        self.connect('draw', self.draw)

    def update(self, values, color, minutes_to_red):
        self.values, self.color, self.minutes_to_red = values, color, minutes_to_red
        self.queue_draw()

    def draw(self, _widget, cr):
        width, height = self.get_allocated_width(), self.get_allocated_height()
        used = [100 - v for v in self.values[-180:]]
        if len(used) < 2:
            return False
        rgba = Gdk.RGBA()
        rgba.parse(self.color)
        lo = max(0, min(used) - 10)
        span = max(len(used), 30)
        ahead = min(60, self.minutes_to_red * 6) if self.minutes_to_red else 0

        def x(i):
            return width * i / (span + ahead)

        def y(v):
            return height - height * (v - lo) / (100 - lo)

        cr.set_source_rgba(0.91, 0.3, 0.24, 0.35)
        cr.set_line_width(1)
        cr.set_dash([2, 3])
        cr.move_to(0, y(85))
        cr.line_to(width, y(85))
        cr.stroke()
        cr.set_dash([])
        start = span - len(used)
        for i, v in enumerate(used):
            cr.line_to(x(start + i), y(v)) if i else cr.move_to(x(start + i), y(v))
        cr.set_source_rgba(rgba.red, rgba.green, rgba.blue, 1)
        cr.set_line_width(1.6)
        cr.set_line_cap(1)
        cr.set_line_join(1)
        path = cr.copy_path()
        cr.stroke()
        cr.append_path(path)
        cr.line_to(x(start + len(used) - 1), height)
        cr.line_to(x(start), height)
        cr.close_path()
        cr.clip()
        import cairo
        gradient = cairo.LinearGradient(0, 0, 0, height)
        gradient.add_color_stop_rgba(0, rgba.red, rgba.green, rgba.blue, 0.35)
        gradient.add_color_stop_rgba(1, rgba.red, rgba.green, rgba.blue, 0.02)
        cr.set_source(gradient)
        cr.paint()
        cr.reset_clip()
        if ahead:
            cr.set_source_rgb(0.91, 0.3, 0.24)
            cr.set_dash([3, 3])
            cr.move_to(x(span - 1), y(used[-1]))
            cr.line_to(width, y(85))
            cr.stroke()
        return False


class BaaWindow(Gtk.Window):
    def __init__(self, client, on_quit):
        super().__init__(title='Baa')
        self.client, self.on_quit = client, on_quit
        self.state = None
        self.show_leftovers = False
        self.toast_id = None
        self.set_default_size(392, 640)
        self.set_size_request(392, -1)
        self.set_resizable(True)
        self.set_border_width(0)
        self.connect('delete-event', lambda *_: self.hide() or True)

        css = Gtk.CssProvider()
        css.load_from_data(b'.card { background: alpha(@theme_fg_color, 0.06); border-radius: 10px; padding: 10px; }'
                           b'.big { font-size: 30px; font-weight: bold; }'
                           b'.warn-bar progress { background: #e74c3c; }'
                           b'progressbar trough, progressbar progress { min-height: 5px; border-radius: 3px; border: none; box-shadow: none; background-image: none; }'
                           b'progressbar.ok progress { background: #2ecc71; } progressbar.falling progress { background: #f39c12; }'
                           b'progressbar.tight progress { background: #e6b800; } progressbar.critical progress { background: #e74c3c; }')
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

        outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        outer.set_border_width(14)
        self.add(outer)

        self.stack = Gtk.Stack()
        self.stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)
        switcher = Gtk.StackSwitcher()
        switcher.set_stack(self.stack)
        switcher.set_halign(Gtk.Align.CENTER)
        outer.pack_start(switcher, False, False, 0)

        self.memory_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.disk_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.gpu_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        for name, title, box in (('memory', 'Memory', self.memory_box), ('disk', 'Disk', self.disk_box), ('gpu', 'GPU', self.gpu_box)):
            scrolled = Gtk.ScrolledWindow()
            scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
            scrolled.set_propagate_natural_height(True)
            scrolled.add(box)
            self.stack.add_titled(scrolled, name, title)
        outer.pack_start(self.stack, True, True, 0)

        self.spark = Spark()
        self.sheep = Sheep()
        self.toast = label('', bold=True)
        outer.pack_start(self.toast, False, False, 0)

        self.limits = self._build_limits()
        outer.pack_start(self.limits, False, False, 0)

        footer = Gtk.Box(spacing=8)
        self.score = label('🐑 nothing baa\'d yet', small=True, dim=True)
        footer.pack_start(self.score, True, True, 0)
        self.mute = Gtk.ToggleButton(label='🔊')
        self.mute.set_relief(Gtk.ReliefStyle.NONE)
        self.mute.set_tooltip_text('baa sound')
        self.mute.connect('toggled', self._mute_toggled)
        footer.pack_end(self.mute, False, False, 0)
        gear = Gtk.ToggleButton(label='⚙')
        gear.set_relief(Gtk.ReliefStyle.NONE)
        gear.set_tooltip_text('warning levels')
        gear.connect('toggled', lambda b: self.limits.set_visible(b.get_active()))
        footer.pack_end(gear, False, False, 0)
        quit_button = Gtk.Button(label='Quit')
        quit_button.set_relief(Gtk.ReliefStyle.NONE)
        quit_button.connect('clicked', lambda _b: self.on_quit())
        footer.pack_end(quit_button, False, False, 0)
        outer.pack_end(footer, False, False, 0)
        outer.pack_end(Gtk.Separator(), False, False, 0)
        outer.show_all()
        self.limits.set_visible(False)
        self.stack.connect('notify::visible-child-name', self._tab_changed)

    # ---- limits -------------------------------------------------------------------------

    def _build_limits(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        box.get_style_context().add_class('card')
        box.pack_start(label('<small><b>WARN ME WHEN</b></small>', dim=True), False, False, 0)
        self.warn_spin = self._limit_row(box, '🟡 getting tight', 5, 50, 'warn')
        self.crit_spin = self._limit_row(box, '🔴 critical', 2, 49, 'crit')
        row = Gtk.Box(spacing=8)
        row.pack_start(label('🟠 heads-up when it\'s dropping fast'), True, True, 0)
        self.trend_switch = Gtk.Switch()
        self.trend_switch.connect('state-set', self._trend_toggled)
        row.pack_end(self.trend_switch, False, False, 0)
        box.pack_start(row, False, False, 0)
        return box

    def _trend_toggled(self, _switch, on):
        if not getattr(self, '_syncing', False):
            self.client.send(f'set trend {"on" if on else "off"}')
        return False

    def _limit_row(self, box, text, low, high, key):
        row = Gtk.Box(spacing=8)
        row.pack_start(label(text), True, True, 0)
        row.pack_start(label('% free', small=True, dim=True), False, False, 0)
        spin = Gtk.SpinButton.new_with_range(low, high, 1)
        spin.connect('value-changed', lambda s: self._set_limit(key, s))
        row.pack_end(spin, False, False, 0)
        box.pack_start(row, False, False, 0)
        return spin

    def _set_limit(self, key, spin):
        if not getattr(self, '_syncing', False) and self.state:
            self.client.send(f'set {key} {int(spin.get_value())}')

    def _mute_toggled(self, button):
        if not getattr(self, '_syncing', False):
            self.client.send(f'set muted {"on" if button.get_active() else "off"}')

    def _tab_changed(self, *_):
        # Opening the disk tab refreshes a stale scan, like the Mac menu does.
        if self.stack.get_visible_child_name() == 'disk':
            self.client.send('disk-scan 900')

    # ---- updating -----------------------------------------------------------------------

    def burst(self):
        self.sheep.burst()

    def flash(self, text):
        self.toast.set_markup(f'<span foreground="#2ecc71">✓ {esc(text)}</span>')
        if self.toast_id:
            GLib.source_remove(self.toast_id)
        self.toast_id = GLib.timeout_add_seconds(6, self._clear_toast)

    def _clear_toast(self):
        self.toast.set_text('')
        self.toast_id = None
        return False

    def update(self, state):
        self.state = state
        health = state['health']
        self.spark.update(state['spark'], COLORS[health['id']], state.get('minutes_to_red'))
        self.sheep.set_wool(wool_for(state['free_pct']))
        s, score = state['settings'], state['score']
        self._syncing = True
        self.warn_spin.set_value(s['warn'])
        self.crit_spin.set_range(2, max(2, s['warn'] - 1))
        self.crit_spin.set_value(s['crit'])
        self.trend_switch.set_active(s['trend'])
        self.mute.set_active(s['muted'])
        self.mute.set_label('🔇' if s['muted'] else '🔊')
        self._syncing = False
        self.score.set_markup('<small>' + (esc(f"🐑 baa'd {size(score['today'])} today · {size(score['all'])} all time")
                                            if score['all'] > 0 else "🐑 nothing baa'd yet") + '</small>')
        if self.get_visible():
            self._fill(self.memory_box, self._memory)
            self._fill(self.disk_box, self._disk)
            self._fill(self.gpu_box, self._gpu_tab)
            if state['disk'].get('scanning') and not getattr(self, '_tick', None):
                self._tick = GLib.timeout_add_seconds(1, self._scan_tick)
            gpu_page = self.gpu_box.get_parent().get_parent() if self.gpu_box.get_parent() else None
            if gpu_page:
                gpu_page.set_visible(bool(state.get('gpus')))

    def _fill(self, box, builder):
        if box is self.memory_box and self.sheep.get_parent():
            self.sheep.get_parent().remove(self.sheep)
        for child in box.get_children():
            if child is self.spark or child is self.sheep:
                box.remove(child)
            else:
                child.destroy()
        builder(box)
        box.show_all()

    def _scan_tick(self):
        self._tick = None
        if self.state and self.state['disk'].get('scanning') and self.get_visible():
            self.refresh()
        return False

    def refresh(self):
        if self.state:
            self.update(self.state)

    # ---- memory tab ---------------------------------------------------------------------

    def _memory(self, box):
        st = self.state
        h = st['health']
        top = Gtk.Box(spacing=14)
        top.pack_start(self.sheep, False, False, 0)
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        text.set_valign(Gtk.Align.CENTER)
        big = Gtk.Box(spacing=4)
        number = Gtk.Label()
        number.set_markup(f'<span size="26000" weight="bold">{st["free_pct"]}</span>')
        big.pack_start(number, False, False, 0)
        big.pack_start(label('% RAM free', dim=True), False, False, 0)
        text.pack_start(big, False, False, 0)
        text.pack_start(label(f'<span foreground="{COLORS[h["id"]]}">●</span> <b>{esc(h["title"])}</b>'), False, False, 0)
        text.pack_start(label(h['line'], small=True, dim=True), False, False, 0)
        top.pack_start(text, True, True, 0)
        box.pack_start(top, False, False, 0)

        box.pack_start(self.spark, False, False, 0)
        swap = (st['memory'] or {}).get('swap_used_bytes', 0)
        minutes = max(1, len(st['spark']) // 6)
        box.pack_start(label(f'last {minutes} min · swap {swap / 1073741824:.1f} GB', small=True, dim=True, xalign=1.0), False, False, 0)

        findings = st['findings']
        if findings:
            if h['id'] == 'ok' and not self.show_leftovers:
                button = Gtk.Button()
                button.set_relief(Gtk.ReliefStyle.NONE)
                row = Gtk.Box(spacing=8)
                plural = '' if len(findings) == 1 else 's'
                row.pack_start(label(f'🧶 {len(findings)} leftover{plural} you could shear'), True, True, 0)
                row.pack_end(label(size(st['freeable_bytes']), dim=True), False, False, 0)
                button.add(row)
                button.connect('clicked', lambda _b: setattr(self, 'show_leftovers', True) or self.refresh())
                box.pack_start(button, False, False, 0)
            else:
                box.pack_start(self._shear_card(), False, False, 0)
                for group in st['groups']:
                    box.pack_start(self._group(group), False, False, 0)

        box.pack_start(section('USING THE MOST'), False, False, 0)
        apps = st['apps'][:5]
        top_bytes = apps[0]['bytes'] if apps else 1
        for app in apps:
            row = Gtk.Box(spacing=8)
            name = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
            name.pack_start(label(app['name'], wrap=False), False, False, 0)
            if app.get('what'):
                name.pack_start(label(app['what'], small=True, dim=True, wrap=False), False, False, 0)
            name.set_size_request(130, -1)
            row.pack_start(name, False, False, 0)
            bar = Gtk.ProgressBar()
            bar.get_style_context().add_class(h['id'])
            bar.set_fraction(app['bytes'] / top_bytes)
            bar.set_valign(Gtk.Align.CENTER)
            row.pack_start(bar, True, True, 0)
            row.pack_end(label(f'{app["bytes"] / 1073741824:.1f} GB', small=True, dim=True, wrap=False, xalign=1.0), False, False, 0)
            box.pack_start(row, False, False, 0)

    def _gpu_tab(self, box):
        for gpu in self.state.get('gpus') or []:
            self._gpu(box, gpu)

    def _gpu(self, box, gpu):
        free_pct = 100 * gpu['free_bytes'] / gpu['total_bytes'] if gpu['total_bytes'] else 100
        box.pack_start(section('GPU', f'{free_pct:.0f}% VRAM free'), False, False, 0)
        row = Gtk.Box(spacing=8)
        row.pack_start(label(gpu['name'], wrap=False), True, True, 0)
        row.pack_end(label(f'{size(gpu["free_bytes"])} free of {size(gpu["total_bytes"])} · {gpu["utilization"]}% busy', small=True, dim=True, wrap=False), False, False, 0)
        box.pack_start(row, False, False, 0)
        bar = Gtk.ProgressBar()
        bar.get_style_context().add_class('critical' if free_pct < self.state['settings']['crit'] else
                                          'tight' if free_pct < self.state['settings']['warn'] else 'ok')
        bar.set_fraction(1 - free_pct / 100)
        box.pack_start(bar, False, False, 0)
        if not gpu['processes']:
            box.pack_start(label('nothing is using it right now', small=True, dim=True), False, False, 0)
        for proc in gpu['processes'][:8]:
            line = Gtk.Box(spacing=8)
            line.pack_start(label(proc['name'], small=True, wrap=False), True, True, 0)
            line.pack_end(label(size(proc['used_bytes']), small=True, dim=True, wrap=False), False, False, 0)
            box.pack_start(line, False, False, 0)

    def _shear_card(self):
        st = self.state
        card = Gtk.Box(spacing=8)
        card.get_style_context().add_class('card')
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        total = Gtk.Label()
        total.set_markup(f'<span size="18000" weight="bold">{esc(size(st["freeable_bytes"]))}</span>')
        total.set_xalign(0)
        text.pack_start(total, False, False, 0)
        text.pack_start(label('of wool to shear', small=True, dim=True), False, False, 0)
        card.pack_start(text, True, True, 0)
        busy = bool(st['busy'])
        button = Gtk.Button(label='Shearing…' if busy else '✂️  Shear')
        button.get_style_context().add_class('suggested-action')
        button.set_sensitive(not busy)
        button.connect('clicked', lambda _b: self.client.send('free-all'))
        card.pack_end(button, False, False, 0)
        return card

    def _group(self, group):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        box.pack_start(label(f'<small><b>{esc(group["header"])}</b></small>', dim=True), False, False, 0)
        busy = set(self.state['busy'])
        for f in group['items']:
            row = Gtk.Box(spacing=8)
            row.pack_start(label(f['emoji']), False, False, 0)
            text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
            text.pack_start(label(f'<b>{esc(f["title"])}</b>', wrap=False), False, False, 0)
            text.pack_start(label(f['detail'], small=True, dim=True), False, False, 0)
            row.pack_start(text, True, True, 0)
            button = Gtk.Button(label='Freeing…' if f['id'] in busy else f['free_label'])
            button.set_sensitive(f['id'] not in busy)
            button.connect('clicked', lambda _b, i=f['id']: self.client.send(f'free {i}'))
            row.pack_end(button, False, False, 0)
            box.pack_start(row, False, False, 0)
        return box

    # ---- disk tab -----------------------------------------------------------------------

    def _disk(self, box):
        st = self.state
        d = st['disk']
        head = Gtk.Box(spacing=6)
        free = f'{d["free_bytes"] / 1e9:.1f}' if d['total_bytes'] else '…'
        number = Gtk.Label()
        number.set_markup(f'<span size="26000" weight="bold">{free}</span>')
        head.pack_start(number, False, False, 0)
        head.pack_start(label('GB free', dim=True), False, False, 0)
        if d['total_bytes']:
            head.pack_end(label(f'of {size(d["total_bytes"])}', small=True, dim=True), False, False, 0)
        box.pack_start(head, False, False, 0)
        if d['total_bytes']:
            bar = Gtk.ProgressBar()
            bar.set_fraction(1 - d['free_bytes'] / d['total_bytes'])
            if d['low']:
                bar.get_style_context().add_class('warn-bar')
            box.pack_start(bar, False, False, 0)

        busy = set(st['busy'])
        junk = [j for j in d['junk'] if not j['review']]
        review = [j for j in d['junk'] if j['review']]
        self._scan_status(box, d)
        if not d['scanned']:
            # Nothing to show yet: say what is happening instead of an empty tab.
            running = max(0, round(time.time() - d['scan_started'])) if d.get('scan_started') else 0
            usual = (f'last time it took {round(d["last_scan_secs"])} s' if d.get('last_scan_secs')
                     else 'the first one usually takes under a minute')
            box.pack_start(label('🔍 scanning your disk…' if d['scanning'] else '🔍 starting the first scan…', bold=True, xalign=0.5), False, False, 8)
            box.pack_start(label(f'{running} s so far · {usual}' if d['scanning'] else 'it begins a few seconds after Baa starts',
                                 small=True, dim=True, xalign=0.5), False, False, 0)
            box.pack_start(label('looking for caches, old builds and what agents left behind', small=True, dim=True, xalign=0.5), False, False, 0)
        elif not junk and not review:
            box.pack_start(label('✨ nothing to clean up', bold=True, xalign=0.5), False, False, 4)
            box.pack_start(label('no old builds or package caches piling up', small=True, dim=True, xalign=0.5), False, False, 0)
        if junk:
            box.pack_start(section('DEV JUNK', f'{size(sum(j["bytes"] for j in junk))} you can clear'), False, False, 0)
            for j in junk[:8]:
                box.pack_start(self._junk_row(j, busy), False, False, 0)
            if len(junk) > 8:
                box.pack_start(label(f'+{len(junk) - 8} more · run baa-core disk', small=True, dim=True), False, False, 0)
        if review:
            box.pack_start(section('LEFT BY AGENTS', 'check each one'), False, False, 0)
            box.pack_start(label('worktrees, scratch folders and downloads you have not touched. '
                                 'Nothing here is cleared in bulk, and nothing with unpushed work is listed.',
                                 small=True, dim=True), False, False, 0)
            for j in review[:12]:
                box.pack_start(self._junk_row(j, busy), False, False, 0)
            if len(review) > 12:
                box.pack_start(label(f'+{len(review) - 12} more · run baa-core disk', small=True, dim=True), False, False, 0)
        self._space(box)

    def _scan_status(self, box, d):
        """One line under the header: how fresh the list is, or that a refresh is running."""
        if not d['scanned']:
            return
        secs = max(0, time.time() - d['scanned_at']) if d.get('scanned_at') else 0
        row = Gtk.Box(spacing=8)
        if d['scanning']:
            running = max(0, round(time.time() - d['scan_started'])) if d.get('scan_started') else 0
            note = f' · this list is from {ago(secs)}, buttons wait for the new one' if d.get('cached') else ''
            row.pack_start(label(f'↻ refreshing… {running} s{note}', small=True, dim=True), True, True, 0)
        else:
            waiting = ' · refresh waits until the machine is quiet' if d.get('waiting') else ''
            row.pack_start(label(f'scanned {ago(secs)}{waiting}', small=True, dim=True), True, True, 0)
            again = Gtk.Button(label='↻ Rescan')
            again.set_relief(Gtk.ReliefStyle.NONE)
            again.connect('clicked', lambda _b: self.client.send('disk-scan'))
            row.pack_end(again, False, False, 0)
        box.pack_start(row, False, False, 0)

    def _junk_row(self, j, busy):
        row = Gtk.Box(spacing=8)
        row.pack_start(label(j['icon']), False, False, 0)
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        text.pack_start(label(f'<b>{esc(j["title"])}</b>', wrap=False), False, False, 0)
        if j['blocked_by']:
            text.pack_start(label(f'<span foreground="#f39c12">{esc(j["blocked_by"])}</span>', small=True), False, False, 0)
        else:
            text.pack_start(label(j['detail'], small=True, dim=True), False, False, 0)
        row.pack_start(text, True, True, 0)
        trashes = j['fix'].get('trash') is not None if isinstance(j['fix'], dict) else False
        verb = 'Trash' if trashes else ('Remove' if j['review'] else 'Clear')
        button = Gtk.Button(label=('Working…' if j['id'] in busy else f'{verb} {size(j["bytes"])}'))
        button.set_sensitive(j['id'] not in busy and not j['blocked_by'] and not self.state['disk'].get('cached'))
        button.set_tooltip_text(self._fix_text(j['fix']))
        button.connect('clicked', lambda _b, i=j['id']: self.client.send(f'clean {i}'))
        row.pack_end(button, False, False, 0)
        return row

    @staticmethod
    def _fix_text(fix):
        if not isinstance(fix, dict):
            return ''
        if 'trash' in fix:
            return 'Moves to the Trash:\n' + '\n'.join(fix['trash'][:8])
        if 'run' in fix:
            return 'Runs: ' + ' '.join(fix['run'][0:1] + fix['run'][1])
        return ''

    def _space(self, box):
        st = self.state
        ai = st['ai']
        space, verdicts = st['space'], st['verdicts']
        known = set()
        for j in st['disk']['junk']:
            if isinstance(j['fix'], dict) and 'trash' in j['fix']:
                known.update(j['fix']['trash'])
        if verdicts is not None:
            safe = [v for v in verdicts if v['verdict'] == 'safe' and v['path'] not in known][:5]
            rest = len([v for v in verdicts if v['verdict'] != 'safe'])
            card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
            card.get_style_context().add_class('card')
            card.pack_start(section('✨ Safe to delete', size(sum(v['bytes'] for v in safe)) if safe else None), False, False, 0)
            for v in safe:
                card.pack_start(self._space_row(v['name'], v['bytes'], v['path'], v['why']), False, False, 0)
            if not safe:
                card.pack_start(label("nothing that's clearly safe", small=True, dim=True), False, False, 0)
            box.pack_start(card, False, False, 0)
            note = (f'{rest} more are yours or apps need them · ' if rest else '') + 'click one to open it'
            box.pack_start(label(note, small=True, dim=True, xalign=0.5), False, False, 0)
        elif space is not None and not ai['asking']:
            card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
            card.get_style_context().add_class('card')
            card.pack_start(section('Biggest folders'), False, False, 0)
            home = st['disk']['path'] + '/'
            for d in space[:5]:
                card.pack_start(self._space_row(d['path'].replace(home, '').replace('/', ' › '), d['bytes'], d['path'], d['path']), False, False, 0)
            if not space:
                card.pack_start(label('no big folders in your home · the rest is the system and apps', small=True, dim=True), False, False, 0)
            box.pack_start(card, False, False, 0)
            if ai['error']:
                box.pack_start(label(f'<span foreground="#f39c12">{esc(ai["error"])}</span>', small=True, xalign=0.5), False, False, 0)
        else:
            working = ai['measuring'] or ai['asking']
            text = (f'asking {ai["cli"] or "AI"} what\'s safe…' if ai['asking'] else
                    'measuring your folders…' if ai['measuring'] else '✨  Find more space')
            button = Gtk.Button(label=text)
            button.set_sensitive(not working)
            button.connect('clicked', lambda _b: self.client.send('space'))
            box.pack_start(button, False, False, 0)
            if ai['cli'] and not working:
                box.pack_start(label(f'only folder names + sizes go to {ai["cli"]} · it never deletes',
                                     small=True, dim=True, xalign=0.5), False, False, 0)

    def _space_row(self, name, nbytes, path, why):
        button = Gtk.Button()
        button.set_relief(Gtk.ReliefStyle.NONE)
        row = Gtk.Box(spacing=8)
        row.pack_start(label(name, wrap=False), True, True, 0)
        if nbytes:
            row.pack_end(label(size(nbytes), small=True, dim=True, wrap=False), False, False, 0)
        button.add(row)
        button.set_tooltip_text(why)
        button.connect('clicked', lambda _b: Gtk.show_uri_on_window(None, 'file://' + path, Gdk.CURRENT_TIME))
        return button
