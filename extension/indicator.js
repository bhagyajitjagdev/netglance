// Netglance: the top bar button.
//
// Shows the speeds the recorder sends, each number and unit in a slot sized
// for the widest text it can hold, so the button never changes width. A click
// opens the card in the panel's menu; resting the pointer on the speeds opens
// the same card in a second menu that takes no input grab (proved in Phase 0,
// tasks 0.8 and 0.9).
//
// SPDX-License-Identifier: MIT

import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as BoxPointer from 'resource:///org/gnome/shell/ui/boxpointer.js';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {API_VERSION, RecorderClient} from './client.js';
import {Card} from './card.js';

const DASH = '–';
const HOVER_OPEN_MS = 300;
const HOVER_CLOSE_MS = 400;
const SHELL_MAJOR = Number(Config.PACKAGE_VERSION.split('.')[0]);

// GNOME 51 takes a parameter object for a menu's open and close.
function openMenu(menu, animate) {
    if (SHELL_MAJOR >= 51)
        menu.open({animate});
    else
        menu.open(animate ? BoxPointer.PopupAnimation.FULL : BoxPointer.PopupAnimation.NONE);
}

function closeMenu(menu, animate) {
    if (SHELL_MAJOR >= 51)
        menu.close({animate});
    else
        menu.close(animate ? BoxPointer.PopupAnimation.FULL : BoxPointer.PopupAnimation.NONE);
}

export const Indicator = GObject.registerClass(
class NetglanceIndicator extends PanelMenu.Button {
    _init() {
        super._init(0.5, 'Netglance', false);
        this.accessible_name = 'Network speed';
        this._openTimer = 0;
        this._closeTimer = 0;

        const box = new St.BoxLayout({style_class: 'netglance-box'});
        this._down = this._direction('↓');
        this._up = this._direction('↑');
        box.add_child(this._down.box);
        box.add_child(this._up.box);
        this.add_child(box);
        this._down.num.connect('notify::mapped', () => this._fitSlots());

        const on = {
            source: id => this._client.call('SetSource', new GLib.Variant('(s)', [id])).catch(e =>
                console.warn(`Netglance: cannot change the network: ${e.message}`)),
            action: name => this._client.activateApp(name),
            start: () => this._client.start(),
        };
        this._card = new Card(this.menu, on);
        // The hover card: a second menu that no menu manager owns, so opening
        // it takes no grab and clicks elsewhere still reach their target.
        this._hoverMenu = new PopupMenu.PopupMenu(this, 0.5, St.Side.TOP);
        this._hoverCard = new Card(this._hoverMenu, on);
        Main.uiGroup.add_child(this._hoverMenu.actor);
        this._hoverMenu.actor.hide();
        this._hoverMenu.actor.reactive = true;
        this._hoverMenu.actor.track_hover = true;

        this.connect('notify::hover', () => this._onHoverChanged());
        this._hoverMenu.actor.connect('notify::hover', () => this._onHoverChanged());
        this.menu.connect('open-state-changed', (_menu, open) => {
            if (open) {
                this._clearTimers();
                closeMenu(this._hoverMenu, false);
                this._refresh();
            }
        });
        this._hoverMenu.connect('open-state-changed', (_menu, open) => {
            if (open)
                this._refresh();
        });
        // Refit the slots when the text size or the display scale changes.
        this._themeChangedId = St.ThemeContext.get_for_stage(global.stage)
            .connect('changed', () => this._fitSlots());

        this._client = new RecorderClient({
            appeared: () => this._onAppeared(),
            vanished: () => this._onVanished(),
            tick: texts => this._onTick(texts),
            changed: names => this._onChanged(names),
            historyChanged: () => {
                if (this.menu.isOpen || this._hoverMenu.isOpen)
                    this._refresh();
            },
        });
        this._show(null);
    }

    _direction(arrow) {
        const box = new St.BoxLayout({style_class: 'netglance-dir', y_align: Clutter.ActorAlign.CENTER});
        // The label fills its slot, so its text is aligned inside it.
        const num = new St.Label({style_class: 'netglance-text netglance-num', x_expand: true,
            y_align: Clutter.ActorAlign.CENTER});
        const unit = new St.Label({style_class: 'netglance-text netglance-unit', x_expand: true,
            y_align: Clutter.ActorAlign.CENTER});
        const numSlot = new St.Bin({child: num});
        const unitSlot = new St.Bin({child: unit});
        box.add_child(new St.Label({text: arrow, style_class: 'netglance-text', y_align: Clutter.ActorAlign.CENTER}));
        box.add_child(numSlot);
        box.add_child(unitSlot);
        return {box, num, unit, numSlot, unitSlot};
    }

    /** A recorder property, or `fallback` (also once the button is being destroyed). */
    _prop(name, fallback = null) {
        return this._client ? this._client.property(name, fallback) : fallback;
    }

    _onAppeared() {
        this._applyShow();
        this._fitSlots();
        this._cardState();
        if (this.menu.isOpen || this._hoverMenu.isOpen)
            this._refresh();
    }

    _onVanished() {
        this._show(null);
        this._cardState();
    }

    _onChanged(names) {
        if (names.includes('Show'))
            this._applyShow();
        if (names.includes('NumberSamples') || names.includes('UnitSamples'))
            this._fitSlots();
        if (names.includes('Notice'))
            this._cardState();
        if ((names.includes('Source') || names.includes('UnitSamples')) &&
            (this.menu.isOpen || this._hoverMenu.isOpen))
            this._refresh();
    }

    _onTick([, , downNumber, downUnit, upNumber, upUnit]) {
        this._show([[downNumber, downUnit], [upNumber, upUnit]]);
    }

    /** Sets the labels, each only when its text changes; `null` shows dashes. */
    _show(texts) {
        [this._down, this._up].forEach((dir, i) => {
            const [num, unit] = texts ? texts[i] : [DASH, ''];
            if (dir.num.text !== num)
                dir.num.text = num;
            if (dir.unit.text !== unit)
                dir.unit.text = unit;
        });
        const off = texts === null;
        if (this._off !== off) {
            this._off = off;
            for (const dir of [this._down, this._up]) {
                if (off)
                    dir.box.add_style_class_name('netglance-off');
                else
                    dir.box.remove_style_class_name('netglance-off');
            }
        }
    }

    /** `Show`: both directions, or one. */
    _applyShow() {
        const show = this._prop('Show', 'both');
        this._down.box.visible = show !== 'up';
        this._up.box.visible = show !== 'down';
    }

    /**
     * Measures every sample in the label's own font and fixes the slot at the
     * widest. The width is fixed (minimum and natural together): a minimum
     * above the natural width makes the Shell abort with a Clutter error.
     * The samples are measured on a copy of the label's text layout, with no
     * width limit: the live label caches layouts made for its current width,
     * and a too-narrow cache would make a too-narrow slot. The layout is in
     * device pixels, so the width is divided by the label's resource scale.
     */
    _fitSlots() {
        const numbers = this._prop('NumberSamples');
        const units = this._prop('UnitSamples');
        if (!numbers || !units || !this._down.num.mapped)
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
            dir.numSlot.width = widest(dir.num, numbers);
            dir.unitSlot.width = widest(dir.unit, units);
        }
    }

    _cardState() {
        if (!this._client)
            return;
        const state = {
            running: this._client.running,
            note: this._prop('Notice', ''),
            update: this._prop('ApiVersion', API_VERSION) > API_VERSION,
        };
        this._card.setState(state);
        this._hoverCard.setState(state);
    }

    /** Fetches the card's figures and the picker, for whichever card is open. */
    _refresh() {
        this._cardState();
        if (!this._client?.running)
            return;
        this._client.call('GetCard').then(figures => {
            this._card.setFigures(figures);
            this._hoverCard.setFigures(figures);
        }).catch(e => this._callFailed(e));
        this._client.call('ListSources').then(([sources]) => {
            const current = this._prop('Source', 'all');
            this._card.setSources(sources, current);
            this._hoverCard.setSources(sources, current);
        }).catch(e => this._callFailed(e));
    }

    _callFailed(e) {
        // Cancelled on disable, or the recorder went away meanwhile.
        if (this._client?.running)
            console.warn(`Netglance: ${e.message}`);
    }

    _onHoverChanged() {
        if (this.hover || this._hoverMenu.actor.hover) {
            this._clearTimer('_closeTimer');
            if (!this.menu.isOpen && !this._hoverMenu.isOpen && !this._openTimer &&
                this._prop('OpenOnHover', true)) {
                this._openTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, HOVER_OPEN_MS, () => {
                    this._openTimer = 0;
                    if (this.hover && !this.menu.isOpen)
                        openMenu(this._hoverMenu, true);
                    return GLib.SOURCE_REMOVE;
                });
            }
        } else {
            this._clearTimer('_openTimer');
            if (this._hoverMenu.isOpen && !this._closeTimer) {
                this._closeTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, HOVER_CLOSE_MS, () => {
                    this._closeTimer = 0;
                    closeMenu(this._hoverMenu, true);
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
        this._client.destroy();
        this._client = null;
        St.ThemeContext.get_for_stage(global.stage).disconnect(this._themeChangedId);
        this._hoverMenu.destroy();
        super._onDestroy();
    }
});
