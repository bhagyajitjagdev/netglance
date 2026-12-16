// Netglance proof extension, Phase 0 (tasks 0.8 to 0.11). Deleted when the
// phase ends; the real extension is written in Phase 3.
//
// Shows the speeds a feeder sends over D-Bus, each number and unit in a slot
// sized for the widest text it can hold, so the button never changes width.
// A click opens the card in the panel's own menu. Resting the pointer on the
// speeds opens the same card in a second menu that takes no input grab.
//
// SPDX-License-Identifier: MIT

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as BoxPointer from 'resource:///org/gnome/shell/ui/boxpointer.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

const BUS_NAME = 'io.github.bhagyajitjagdev.Netglance.Devel.Spike';
const OBJECT_PATH = '/io/github/bhagyajitjagdev/Netglance/Devel/Spike';
const PANEL_IFACE = 'io.github.bhagyajitjagdev.Netglance.Panel1';
const DASH = '–';
const HOVER_OPEN_MS = 300;
const HOVER_CLOSE_MS = 400;

// The mockup's fixed week, in bytes (download, upload), Thu 10 to Wed 16 Dec.
const WEEK = [
    ['Thu 10 Dec', 4.82e9, 610e6], ['Fri 11 Dec', 2.14e9, 330e6],
    ['Sat 12 Dec', 7.95e9, 480e6], ['Sun 13 Dec', 6.30e9, 1.92e9],
    ['Mon 14 Dec', 1.87e9, 290e6], ['Tue 15 Dec', 3.41e9, 720e6],
    ['Today', 2.26e9, 410e6],
];
const DOWN_RGB = [0x62 / 255, 0xa0 / 255, 0xea / 255];
const UP_RGB = [0xe6 / 255, 0x61 / 255, 0x00 / 255];

// Placeholder formatting for the proof only; the recorder formats in Rust.
function bytes(n) {
    const units = ['B', 'kB', 'MB', 'GB', 'TB'];
    let i = 0;
    while (n >= 999.5 && i < units.length - 1) {
        n /= 1000;
        i++;
    }
    const text = i === 0 ? `${Math.round(n)}` : n < 9.995 ? n.toFixed(2) : n < 99.95 ? n.toFixed(1) : `${Math.round(n)}`;
    return `${text} ${units[i]}`;
}

function topRoundedBar(cr, x, y, w, h, r) {
    r = Math.min(r, w / 2, h);
    cr.moveTo(x, y + h);
    cr.lineTo(x, y + r);
    cr.arc(x + r, y + r, r, Math.PI, 1.5 * Math.PI);
    cr.lineTo(x + w - r, y);
    cr.arc(x + w - r, y + r, r, 1.5 * Math.PI, 2 * Math.PI);
    cr.lineTo(x + w, y + h);
    cr.closePath();
    cr.fill();
}

// Fills a menu with the card: today, a 7-day chart with a row per day, and two buttons.
function buildCard(menu) {
    const box = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, style_class: 'netglance-card'});

    box.add_child(new St.Label({text: 'Today', style_class: 'netglance-caption'}));
    const today = new St.BoxLayout({style_class: 'netglance-today'});
    const [, td, tu] = WEEK[WEEK.length - 1];
    today.add_child(new St.Label({text: `↓ ${bytes(td)}`}));
    today.add_child(new St.Label({text: `↑ ${bytes(tu)}`}));
    box.add_child(today);

    box.add_child(new St.Label({text: 'Last 7 days', style_class: 'netglance-caption'}));
    const chart = new St.DrawingArea({height: 72, x_expand: true});
    chart.connect('repaint', area => {
        const cr = area.get_context();
        const [w, h] = area.get_surface_size();
        const top = Math.max(...WEEK.map(([, d, u]) => Math.max(d, u)));
        const band = w / WEEK.length;
        const bar = Math.max(2, Math.min(12, Math.floor((band - 8) / 2)));
        WEEK.forEach(([, d, u], i) => {
            const cx = band * i + band / 2;
            cr.setSourceRGB(...DOWN_RGB);
            if (d > 0)
                topRoundedBar(cr, cx - bar - 1, h - Math.max(1.5, (d / top) * h), bar, Math.max(1.5, (d / top) * h), 3);
            cr.setSourceRGB(...UP_RGB);
            if (u > 0)
                topRoundedBar(cr, cx + 1, h - Math.max(1.5, (u / top) * h), bar, Math.max(1.5, (u / top) * h), 3);
        });
        cr.$dispose();
    });
    box.add_child(chart);
    const days = new St.BoxLayout({style_class: 'netglance-days', x_expand: true});
    for (const [name] of WEEK)
        days.add_child(new St.Label({text: name === 'Today' ? 'Wed' : name.slice(0, 3), style_class: 'netglance-day', x_expand: true}));
    box.add_child(days);

    const row = (cells, style) => {
        const r = new St.BoxLayout({style_class: `netglance-row ${style ?? ''}`});
        r.add_child(cells[0]);
        cells[0].x_expand = true;
        for (const c of cells.slice(1)) {
            c.add_style_class_name('netglance-cell');
            r.add_child(c);
        }
        return r;
    };
    const head = (swatch, text) => {
        const b = new St.BoxLayout({style: 'spacing: 6px', x_align: Clutter.ActorAlign.END});
        b.add_child(new St.Widget({style_class: swatch, y_align: Clutter.ActorAlign.CENTER}));
        b.add_child(new St.Label({text, style_class: 'netglance-caption'}));
        return b;
    };
    const table = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, style: 'spacing: 3px; margin-top: 6px'});
    table.add_child(row([new St.Label({text: ''}), head('netglance-swatch-down', 'Download'), head('netglance-swatch-up', 'Upload')]));
    let sd = 0, su = 0;
    WEEK.forEach(([name, d, u], i) => {
        sd += d;
        su += u;
        table.add_child(row([new St.Label({text: name}), new St.Label({text: bytes(d), style: 'min-width: 5.5em'}),
            new St.Label({text: bytes(u), style: 'min-width: 5.5em'})], i === WEEK.length - 1 ? 'netglance-row-now' : ''));
    });
    table.add_child(row([new St.Label({text: 'Total'}), new St.Label({text: bytes(sd), style: 'min-width: 5.5em'}),
        new St.Label({text: bytes(su), style: 'min-width: 5.5em'})], 'netglance-row-total'));
    box.add_child(table);

    const item = new PopupMenu.PopupBaseMenuItem({reactive: false, can_focus: false});
    item.add_child(box);
    menu.addMenuItem(item);
    menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
    menu.addMenuItem(new PopupMenu.PopupMenuItem('Open History'));
    menu.addMenuItem(new PopupMenu.PopupMenuItem('Settings'));
}

const Indicator = GObject.registerClass(
class NetglanceProofIndicator extends PanelMenu.Button {
    _init() {
        super._init(0.5, 'Netglance', false);
        this._cancellable = new Gio.Cancellable();
        this._samples = null;
        this._openTimer = 0;
        this._closeTimer = 0;

        const box = new St.BoxLayout({style_class: 'netglance-box'});
        this._down = this._direction('↓');
        this._up = this._direction('↑');
        box.add_child(this._down.box);
        box.add_child(this._up.box);
        this.add_child(box);
        this._show(null);
        this._down.num.connect('notify::mapped', () => this._fitSlots());

        buildCard(this.menu);
        // The hover card: a second menu that no menu manager owns, so opening
        // it takes no grab and clicks elsewhere still reach their target.
        this._hoverMenu = new PopupMenu.PopupMenu(this, 0.5, St.Side.TOP);
        buildCard(this._hoverMenu);
        Main.uiGroup.add_child(this._hoverMenu.actor);
        this._hoverMenu.actor.hide();
        this._hoverMenu.actor.reactive = true;
        this._hoverMenu.actor.track_hover = true;

        this.connect('notify::hover', () => this._onHoverChanged());
        this._hoverMenu.actor.connect('notify::hover', () => this._onHoverChanged());
        this.menu.connect('open-state-changed', (menu, open) => {
            if (open) {
                this._clearTimers();
                this._hoverMenu.close(BoxPointer.PopupAnimation.NONE);
            }
        });
        // Refit the slots when the text size or the display scale changes.
        this._themeChangedId = St.ThemeContext.get_for_stage(global.stage)
            .connect('changed', () => this._fitSlots());

        this._tickId = Gio.DBus.session.signal_subscribe(BUS_NAME, PANEL_IFACE, 'Tick',
            OBJECT_PATH, null, Gio.DBusSignalFlags.NONE,
            (_c, _s, _p, _i, _n, params) => this._onTick(params));
        this._watchId = Gio.bus_watch_name(Gio.BusType.SESSION, BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            () => this._onAppeared(), () => this._show(null));
    }

    _direction(arrow) {
        const box = new St.BoxLayout({style_class: 'netglance-dir', y_align: Clutter.ActorAlign.CENTER});
        // The label fills its slot, so its text is aligned inside it.
        const num = new St.Label({style_class: 'netglance-text netglance-num', x_expand: true, y_align: Clutter.ActorAlign.CENTER});
        const unit = new St.Label({style_class: 'netglance-text netglance-unit', x_expand: true, y_align: Clutter.ActorAlign.CENTER});
        const numSlot = new St.Bin({child: num});
        const unitSlot = new St.Bin({child: unit});
        box.add_child(new St.Label({text: arrow, style_class: 'netglance-text', y_align: Clutter.ActorAlign.CENTER}));
        box.add_child(numSlot);
        box.add_child(unitSlot);
        return {box, num, unit, numSlot, unitSlot};
    }

    _onAppeared() {
        console.log('netglance-proof: feeder appeared');
        Gio.DBus.session.call(BUS_NAME, OBJECT_PATH, 'org.freedesktop.DBus.Properties', 'GetAll',
            new GLib.Variant('(s)', [PANEL_IFACE]), new GLib.VariantType('(a{sv})'),
            Gio.DBusCallFlags.NO_AUTO_START, 2000, this._cancellable, (conn, res) => {
                try {
                    const [props] = conn.call_finish(res).recursiveUnpack();
                    this._samples = {numbers: props.NumberSamples ?? [], units: props.UnitSamples ?? []};
                    this._fitSlots();
                } catch (e) {
                    if (!e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED))
                        console.warn(`netglance-proof: cannot read the feeder's properties: ${e.message}`);
                }
            });
    }

    // Measures every sample in the label's own font and fixes the slot at the
    // widest. The width is fixed (minimum and natural together): a minimum
    // above the natural width makes the Shell abort with a Clutter error.
    // The samples are measured on a copy of the label's text layout, with no
    // width limit: the live label caches layouts made for its current width,
    // and a too-narrow cache would make a too-narrow slot. The layout is in
    // device pixels, so the width is divided by the label's resource scale.
    _fitSlots() {
        if (!this._samples || !this._down.num.mapped)
            return;
        const widest = (label, samples) => {
            const layout = label.clutter_text.get_layout().copy();
            layout.set_width(-1);
            layout.set_ellipsize(Pango.EllipsizeMode.NONE);
            let width = 0;
            for (const text of [...samples, DASH]) {
                layout.set_text(text, -1);
                const [, logical] = layout.get_pixel_extents();
                width = Math.max(width, logical.x + logical.width);
            }
            const scale = label.clutter_text.get_resource_scale() || 1;
            return Math.ceil(width / scale + label.get_theme_node().get_horizontal_padding());
        };
        for (const dir of [this._down, this._up]) {
            dir.numSlot.width = widest(dir.num, this._samples.numbers);
            dir.unitSlot.width = widest(dir.unit, this._samples.units);
        }
        // Proof only: the check reads when the slots were fitted, and for what.
        console.log(`netglance-proof: slots fitted for ${this._samples.units.join(' ')}: ` +
            `${this._down.numSlot.width} + ${this._down.unitSlot.width}`);
    }

    _onTick(params) {
        const [, , down, up] = params.deepUnpack();
        this._show([down, up]);
    }

    _show(texts) {
        const split = text => {
            const i = text.lastIndexOf(' ');
            return i < 0 ? [text, ''] : [text.slice(0, i), text.slice(i + 1)];
        };
        [this._down, this._up].forEach((dir, i) => {
            const [num, unit] = texts ? split(texts[i]) : [DASH, ''];
            if (dir.num.text !== num)
                dir.num.text = num;
            if (dir.unit.text !== unit)
                dir.unit.text = unit;
        });
    }

    _onHoverChanged() {
        if (this.hover || this._hoverMenu.actor.hover) {
            this._clearTimer('_closeTimer');
            if (!this.menu.isOpen && !this._hoverMenu.isOpen && !this._openTimer) {
                this._openTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, HOVER_OPEN_MS, () => {
                    this._openTimer = 0;
                    if (this.hover && !this.menu.isOpen)
                        this._hoverMenu.open(BoxPointer.PopupAnimation.FULL);
                    return GLib.SOURCE_REMOVE;
                });
            }
        } else {
            this._clearTimer('_openTimer');
            if (this._hoverMenu.isOpen && !this._closeTimer) {
                this._closeTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, HOVER_CLOSE_MS, () => {
                    this._closeTimer = 0;
                    this._hoverMenu.close(BoxPointer.PopupAnimation.FULL);
                    return GLib.SOURCE_REMOVE;
                });
            }
        }
    }

    _clearTimer(name) {
        if (this[name]) {
            GLib.source_remove(this[name]);
            this[name] = 0;
        }
    }

    _clearTimers() {
        this._clearTimer('_openTimer');
        this._clearTimer('_closeTimer');
    }

    _onDestroy() {
        this._clearTimers();
        this._cancellable.cancel();
        Gio.bus_unwatch_name(this._watchId);
        Gio.DBus.session.signal_unsubscribe(this._tickId);
        St.ThemeContext.get_for_stage(global.stage).disconnect(this._themeChangedId);
        this._hoverMenu.destroy();
        super._onDestroy();
    }
});

export default class NetglanceProofExtension extends Extension {
    enable() {
        this._indicator = new Indicator();
        Main.panel.addToStatusArea(this.uuid, this._indicator, 0, 'right');
    }

    disable() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
