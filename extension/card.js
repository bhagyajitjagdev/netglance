// Netglance: the card under the top bar button.
//
// Today's download and upload, the last seven days as bars and rows, the
// network picker, and the app's two actions. Every figure arrives as text
// from the recorder (Panel1.GetCard); this file only places it. Look and
// wording: the "Card" section of ui-mockup.html.
//
// SPDX-License-Identifier: MIT

import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

const BAR_CAP = 12;
const MIN_BAR = 1.5;

/**
 * Content that is neither a choice nor greyed out: a reactive item that
 * cannot be activated, hovered or focused. (An inactive item would be shown
 * insensitive, which greys its text.)
 */
function contentItem(child) {
    const item = new PopupMenu.PopupBaseMenuItem({activate: false, hover: false, can_focus: false});
    item.add_child(child);
    return item;
}

function label(text, style = '', extra = {}) {
    return new St.Label({text, style_class: style, y_align: Clutter.ActorAlign.CENTER, ...extra});
}

function topRoundedBar(cr, x, y, w, h) {
    const r = Math.min(4, w / 2, h);
    cr.moveTo(x, y + h);
    cr.lineTo(x, y + r);
    cr.arc(x + r, y + r, r, Math.PI, 1.5 * Math.PI);
    cr.lineTo(x + w - r, y);
    cr.arc(x + w - r, y + r, r, 1.5 * Math.PI, 2 * Math.PI);
    cr.lineTo(x + w, y + h);
    cr.closePath();
    cr.fill();
}

export class Card {
    /**
     * @param {PopupMenu.PopupMenu} menu - filled with the card
     * @param {object} on - callbacks: source(id), action(name), start()
     */
    constructor(menu, on) {
        this._menu = menu;
        this._on = on;
        this._days = [];

        // A note at the top: not recording, an update, a problem.
        this._noteIcon = new St.Icon({icon_name: 'dialog-warning-symbolic', style_class: 'netglance-note-icon',
            y_align: Clutter.ActorAlign.START});
        this._noteTitle = label('', 'netglance-note-title');
        this._noteText = label('', 'netglance-note-text');
        // Wrapped at the card's width, not ellipsized (St's default).
        this._noteText.clutter_text.line_wrap = true;
        this._noteText.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        this._startButton = new St.Button({label: 'Start Recording', style_class: 'button netglance-start',
            x_align: Clutter.ActorAlign.START, can_focus: true});
        this._startButton.connect('clicked', () => this._on.start());
        const noteTexts = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, x_expand: true});
        noteTexts.add_child(this._noteTitle);
        noteTexts.add_child(this._noteText);
        noteTexts.add_child(this._startButton);
        const note = new St.BoxLayout({style_class: 'netglance-note', x_expand: true});
        note.add_child(this._noteIcon);
        note.add_child(noteTexts);
        this._noteItem = contentItem(note);
        this._noteSeparator = new PopupMenu.PopupSeparatorMenuItem();
        menu.addMenuItem(this._noteItem);
        menu.addMenuItem(this._noteSeparator);

        // Today.
        const today = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, style_class: 'netglance-section',
            x_expand: true});
        today.add_child(label('Today', 'netglance-caption'));
        const todayRow = new St.BoxLayout({style_class: 'netglance-today'});
        this._todayDown = label('↓ –');
        this._todayUp = label('↑ –');
        todayRow.add_child(this._todayDown);
        todayRow.add_child(this._todayUp);
        today.add_child(todayRow);
        this._todayItem = contentItem(today);
        menu.addMenuItem(this._todayItem);
        this._weekSeparator = new PopupMenu.PopupSeparatorMenuItem();
        menu.addMenuItem(this._weekSeparator);

        // The last seven days: bars, their days, and a row for each.
        const week = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, style_class: 'netglance-card',
            x_expand: true});
        week.add_child(label('Last 7 days', 'netglance-caption'));
        this._chart = new St.DrawingArea({style_class: 'netglance-chart', x_expand: true});
        this._chart.connect('repaint', area => this._paint(area));
        week.add_child(this._chart);
        this._dayLabels = new St.BoxLayout({style_class: 'netglance-days', x_expand: true});
        week.add_child(this._dayLabels);
        this._table = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, style_class: 'netglance-table'});
        week.add_child(this._table);
        this._weekItem = contentItem(week);
        this._weekItem.accessible_name = 'Download and upload for each of the last seven days';
        menu.addMenuItem(this._weekItem);

        // The picker.
        this._sourcesSeparator = new PopupMenu.PopupSeparatorMenuItem();
        menu.addMenuItem(this._sourcesSeparator);
        this._sources = new PopupMenu.PopupMenuSection();
        menu.addMenuItem(this._sources);

        // The app.
        menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        this._history = new PopupMenu.PopupMenuItem('Open History');
        this._history.connect('activate', () => this._on.action('show-history'));
        menu.addMenuItem(this._history);
        this._settings = new PopupMenu.PopupMenuItem('Settings');
        this._settings.connect('activate', () => this._on.action('preferences'));
        menu.addMenuItem(this._settings);

        this.setState({running: false});
    }

    /**
     * What the card says above its figures.
     * @param {object} state - running (bool), note (text or ''), update (bool)
     */
    setState({running, note = '', update = false}) {
        let title = '', text = '';
        if (!running) {
            title = 'Netglance is not recording';
            text = 'Speeds and history are paused until it starts again.';
        } else if (update) {
            text = 'Log out and back in to finish updating Netglance.';
        } else if (note) {
            text = note;
        }
        this._setText(this._noteTitle, title);
        this._noteTitle.visible = title !== '';
        this._setText(this._noteText, text);
        this._startButton.visible = !running;
        this._noteItem.visible = title !== '' || text !== '';
        this._noteSeparator.visible = running && this._noteItem.visible;
        for (const actor of [this._todayItem, this._weekSeparator, this._weekItem, this._sourcesSeparator,
            this._sources.actor])
            actor.visible = running;
    }

    _setText(actor, text) {
        if (actor.text !== text)
            actor.text = text;
    }

    /** Panel1.GetCard's answer: today, seven days, the week's total. */
    setFigures([todayDown, todayUp, days, totalDown, totalUp]) {
        this._setText(this._todayDown, `↓ ${todayDown}`);
        this._setText(this._todayUp, `↑ ${todayUp}`);
        this._days = days;
        this._dayLabels.destroy_all_children();
        for (const [, short] of days)
            this._dayLabels.add_child(label(short, 'netglance-day', {x_expand: true}));

        this._table.destroy_all_children();
        const row = (cells, style = '') => {
            const box = new St.BoxLayout({style_class: `netglance-row ${style}`});
            cells[0].x_expand = true;
            box.add_child(cells[0]);
            for (const cell of cells.slice(1)) {
                cell.add_style_class_name('netglance-cell');
                box.add_child(cell);
            }
            this._table.add_child(box);
        };
        const head = (swatch, text) => {
            const box = new St.BoxLayout({style: 'spacing: 6px', x_align: Clutter.ActorAlign.END,
                style_class: 'netglance-cell'});
            box.add_child(new St.Widget({style_class: `netglance-swatch ${swatch}`, y_align: Clutter.ActorAlign.CENTER}));
            box.add_child(label(text, 'netglance-head'));
            return box;
        };
        row([label(''), head('netglance-swatch-down', 'Download'), head('netglance-swatch-up', 'Upload')]);
        days.forEach(([name, , down, up], i) =>
            row([label(name), label(down), label(up)], i === days.length - 1 ? 'netglance-row-now' : ''));
        row([label('Total'), label(totalDown), label(totalUp)], 'netglance-row-total');
        this._chart.queue_repaint();
    }

    _paint(area) {
        const cr = area.get_context();
        const [width, height] = area.get_surface_size();
        const node = area.get_theme_node();
        const [, down] = node.lookup_color('-netglance-down', false);
        const [, up] = node.lookup_color('-netglance-up', false);
        const n = Math.max(1, this._days.length);
        const band = width / n;
        const bar = Math.max(2, Math.min(BAR_CAP, Math.floor((band - 2 - Math.min(12, band * 0.34)) / 2)));
        this._days.forEach(([, , , , downHeight, upHeight], i) => {
            const centre = band * i + band / 2;
            for (const [fraction, colour, x] of [[downHeight, down, centre - bar - 1], [upHeight, up, centre + 1]]) {
                if (fraction <= 0)
                    continue;
                const h = Math.min(height, Math.max(MIN_BAR, fraction * height));
                cr.setSourceRGBA(colour.red / 255, colour.green / 255, colour.blue / 255, colour.alpha / 255);
                topRoundedBar(cr, x, height - h, bar, h);
            }
        });
        cr.$dispose();
    }

    /** Panel1.ListSources's answer, with the one the bar shows marked. */
    setSources(sources, current) {
        this._sources.removeAll();
        for (const [id, name, detail] of sources) {
            const item = new PopupMenu.PopupMenuItem(name);
            if (detail)
                item.add_child(label(detail, 'netglance-detail', {x_expand: true, x_align: Clutter.ActorAlign.END}));
            item.setOrnament(id === current ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
            item.connect('activate', () => this._on.source(id));
            this._sources.addMenuItem(item);
        }
    }
}
