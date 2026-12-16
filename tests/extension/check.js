// Automated checks of the Netglance extension (Phase 3), ported from the
// Phase 0 proof script (git show 542c4b0:spikes/extension/check.js).
//
// Runs inside a headless GNOME Shell started by tools/headless.sh with
// HEADLESS_SHELL_SCRIPT set to this file (`make ext-check`), so it sees the
// panel and the extension directly. It starts the real recorder
// ($NETGLANCE_FEEDER) on the run's private session bus, replaying traces it
// writes, with a scratch history and no system bus; it changes the
// recorder's settings through the run's private key file. It writes
// results.json and screenshots into $NETGLANCE_CHECK_DIR and throws when a
// check fails, which makes the Shell exit with an error. Exported names must
// not contain underscores: the Shell treats such exports as performance
// event handlers.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
import {ExtensionState} from 'resource:///org/gnome/shell/misc/extensionUtils.js';

export const METRICS = {};

const UUID = 'netglance-devel@bhagyajitjagdev.github.io';
const BUS_NAME = 'io.github.bhagyajitjagdev.Netglance.Devel.Recorder';
const OBJECT_PATH = '/io/github/bhagyajitjagdev/Netglance/Devel/Recorder';
const PANEL = 'io.github.bhagyajitjagdev.Netglance.Panel1';
const FEEDER = GLib.getenv('NETGLANCE_FEEDER');
const OUT = GLib.getenv('NETGLANCE_CHECK_DIR');
const SCHEMA = GLib.getenv('NETGLANCE_SCHEMA');
const SCALE = Number(GLib.getenv('NETGLANCE_SCALE') ?? '1');
const SUFFIX = SCALE === 1 ? '' : `-${SCALE}x`;
const DASH = '–';
const K = 1e3, M = 1e6;
// The mockup's width test (ui-mockup.html, WTEST): every digit and unit edge.
const WTEST = [[0, 0], [9.99 * K, 9.99 * K], [10 * K, 10 * K], [99.9 * K, 99.9 * K], [100 * K, 100 * K],
    [999 * K, 999 * K], [1 * M, 1 * M], [9.99 * M, 12.3 * M], [99.9 * M, 123 * M], [999 * M, 999 * M], [1e9, 1e9]];

const results = {checks: [], measured: {}, screenshots: []};

function check(name, ok, detail = null) {
    results.checks.push({name, ok: Boolean(ok), detail});
}

const now = () => GLib.get_monotonic_time() / 1000;
const sleep = ms => Scripting.sleep(ms);

/** Waits until test() is true; returns the milliseconds it took, or -1. */
async function until(test, timeoutMs, stepMs = 10) {
    const start = now();
    while (!test()) {
        if (now() - start > timeoutMs)
            return -1;
        await sleep(stepMs);
    }
    return Math.round(now() - start);
}

const indicator = () => Main.panel.statusArea[UUID] ?? null;
function shown() {
    const i = indicator();
    if (!i)
        return null;
    const dir = d => (d.box.visible ? `${d.num.text} ${d.unit.text}` : 'hidden');
    return `↓ ${dir(i._down)}  ↑ ${dir(i._up)}`;
}
const isDash = () => indicator()?._down.num.text === DASH;

// The recorder's settings, in the run's private key file.
const settings = () => new Gio.Settings({schema_id: SCHEMA});

/**
 * A trace for the recorder: one line a second from now. `ifaces` holds
 * [name, kind, speeds], each speed [received, sent] in bytes a second,
 * used in turn and cycled `rounds` times.
 */
function trace(ifaces, rounds = 1) {
    const lines = ['boot check-boot'];
    ifaces.forEach(([name, kind], i) => lines.push(`iface ${name} ${kind} physical ${i + 2}`));
    const counters = ifaces.map(() => [1e6, 1e5]);
    const steps = Math.max(...ifaces.map(([, , s]) => s.length)) * rounds;
    const t0 = Date.now();
    for (let k = 0; k <= steps; k++) {
        if (k > 0) {
            ifaces.forEach(([, , speeds], i) => {
                const [rx, tx] = speeds[(k - 1) % speeds.length];
                counters[i][0] += Math.round(rx);
                counters[i][1] += Math.round(tx);
            });
        }
        const cells = ifaces.map(([name], i) => `${name}=${counters[i][0]},${counters[i][1]}`).join(' ');
        lines.push(`at ${k * 1000} ${k * 1000} ${t0 + k * 1000} ${cells}`);
    }
    return `${lines.join('\n')}\n`;
}

const feeders = new Set();
let feederCount = 0;

/** Starts the recorder replaying a trace, with its own scratch history. */
function spawnFeeder(text, {data = null} = {}) {
    feederCount++;
    const path = `${OUT}/trace-${feederCount}.txt`;
    GLib.file_set_contents(path, text);
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.STDOUT_SILENCE});
    launcher.setenv('NETGLANCE_TRACE', path, true);
    launcher.setenv('NETGLANCE_DATA_DIR', data ?? `${OUT}/data-${feederCount}`, true);
    launcher.setenv('DBUS_SYSTEM_BUS_ADDRESS', 'unix:path=/nonexistent', true);
    launcher.unsetenv('JOURNAL_STREAM');
    launcher.set_stderr_file_path(`${OUT}/recorder-${feederCount}.log`);
    const proc = launcher.spawnv([FEEDER]);
    feeders.add(proc);
    return proc;
}

function stopFeeder(proc) {
    feeders.delete(proc);
    return new Promise(resolve => {
        proc.send_signal(15);
        proc.wait_async(null, (p, res) => {
            try {
                p.wait_finish(res);
            } catch {
                // already gone
            }
            resolve();
        });
    });
}

/** Calls a Panel1 method on the recorder; resolves with the unpacked reply. */
function panelCall(method, params = null) {
    return new Promise((resolve, reject) => Gio.DBus.session.call(BUS_NAME, OBJECT_PATH, PANEL, method, params,
        null, Gio.DBusCallFlags.NO_AUTO_START, 3000, null, (c, res) => {
            try {
                resolve(c.call_finish(res).deepUnpack());
            } catch (e) {
                reject(e);
            }
        }));
}

// The stage reports no size in a headless Shell, so areas are clamped to the
// monitor; an empty area is refused, because asking for one crashes the Shell.
function screen() {
    const m = Main.layoutManager.primaryMonitor;
    return {x: m.x, y: m.y, width: m.width, height: m.height};
}

async function shot(name, x, y, w, h) {
    const s = screen();
    x = Math.max(s.x, Math.floor(x));
    y = Math.max(s.y, Math.floor(y));
    w = Math.min(Math.ceil(w), s.x + s.width - x);
    h = Math.min(Math.ceil(h), s.y + s.height - y);
    if (!(w > 0 && h > 0)) {
        check(`screenshot ${name} has an area`, false, {x, y, w, h});
        return;
    }
    const path = `${OUT}/${name}${SUFFIX}.png`;
    const stream = Gio.File.new_for_path(path).replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot_area(x, y, w, h, stream);
    stream.close(null);
    results.screenshots.push(path);
}

function panelShot(name) {
    const [x] = indicator().get_transformed_position();
    return shot(name, x - 80, 0, screen().width - x + 80, Main.panel.height);
}

function menuShot(name, menu) {
    const actor = menu.actor;
    const [x, y] = actor.get_transformed_position();
    return shot(name, x - 12, 0, actor.width + 24, y + actor.height + 12);
}

// GNOME's own measurement of a text, on a fresh label (no cached layout)
// styled like the slot's label because it sits in the same box.
function freshWidth(dir, styleClass, text) {
    const label = new St.Label({style_class: styleClass, text});
    dir.box.add_child(label);
    label.hide();
    const width = label.get_preferred_width(-1)[1];
    label.destroy();
    return width;
}

/** Each slot is as wide as its widest sample, no more and no less (3.1, 3.6). */
function slotFitCheck(label) {
    const ind = indicator();
    const numbers = ind._client.property('NumberSamples');
    const units = ind._client.property('UnitSamples');
    // Measured in a direction that is showing: a hidden box styles nothing.
    const dir = ind._down.box.visible ? ind._down : ind._up;
    const want = {
        num: Math.max(...[...numbers, DASH].map(t => freshWidth(dir, 'netglance-text netglance-num', t))),
        unit: Math.max(...[...units, DASH].map(t => freshWidth(dir, 'netglance-text netglance-unit', t))),
    };
    const got = {num: dir.numSlot.width, unit: dir.unitSlot.width};
    results.measured[`slots-${label}`] = {got, want, scale: global.display.get_monitor_scale(0)};
    check(`${label}: each slot is as wide as its widest text`,
        Math.abs(got.num - want.num) <= 1.5 && Math.abs(got.unit - want.unit) <= 1.5, {got, want});
}

function displayConfig(method, params) {
    return new Promise((resolve, reject) => {
        Gio.DBus.session.call('org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
            'org.gnome.Mutter.DisplayConfig', method, params, null, Gio.DBusCallFlags.NONE, 5000, null,
            (conn, res) => {
                try {
                    resolve(conn.call_finish(res));
                } catch (e) {
                    reject(e);
                }
            });
    });
}

// Sets the virtual monitor's scale through Mutter's own interface on the
// private bus (a 200% screen needs a 2560x1440 monitor), answering the
// keep-changes dialog as "Keep Changes" would.
async function setScale(scale) {
    try {
        const [serial, monitors] = (await displayConfig('GetCurrentState', null)).deepUnpack();
        const [[connector], modes] = monitors[0];
        const current = modes.find(m => m[6]['is-current']?.unpack()) ?? modes[0];
        const config = new GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})',
            [serial, 1, [[0, 0, scale, 0, true, [[connector, current[0], {}]]]], {}]);
        let asked = false;
        const id = global.window_manager.connect('confirm-display-change', () => (asked = true));
        await displayConfig('ApplyMonitorsConfig', config);
        const took = await until(() => global.display.get_monitor_scale(0) === scale, 5000);
        const askedMs = await until(() => asked, 2000);
        global.window_manager.disconnect(id);
        const findDialog = () => Main.layoutManager.modalDialogGroup.get_children()
            .find(d => d.constructor?.name === 'DisplayChangeDialog');
        if (askedMs >= 0)
            await until(() => findDialog(), 3000);
        findDialog()?._onSuccess();
        const closedMs = await until(() => !findDialog(), 3000);
        check('no display-change dialog is left open', closedMs >= 0, {askedMs, closedMs});
        check(`the monitor runs at ${scale * 100}%`, took >= 0, {connector, mode: current[0]});
    } catch (e) {
        check(`the monitor runs at ${scale * 100}%`, false, e.message);
    }
}

// 3.2: before the recorder, while it runs, when it stops and comes back.
async function clientRun() {
    check('with no recorder the bar shows dashes', isDash(), shown());
    await panelShot('bar-no-recorder');
    const s = settings();
    s.set_uint('update-interval-ms', 1000);
    let feeder = spawnFeeder(trace([['wlp0s20f3', 'wifi', [[1234567, 45600]]]], 120));
    const appeared = await until(() => shown() === '↓ 1.23 MB/s  ↑ 45.6 kB/s', 5000);
    check('the labels follow the recorder', appeared >= 0, {appeared, shown: shown()});
    // Attached: the recorder samples at the set interval, not every 5 seconds.
    let ticks = 0;
    const counter = Gio.DBus.session.signal_subscribe(BUS_NAME, PANEL, 'Tick', OBJECT_PATH, null,
        Gio.DBusSignalFlags.NONE, () => ticks++);
    await sleep(3200);
    Gio.DBus.session.signal_unsubscribe(counter);
    check('attached, the recorder ticks every second', ticks >= 3 && ticks <= 4, ticks);
    await panelShot('bar');

    // show = down: one label left within one interval.
    s.set_string('show', 'down');
    const oneLeft = await until(() => !indicator()._up.box.visible && indicator()._down.box.visible, 2000);
    check('show = down leaves the download label', oneLeft >= 0 && oneLeft <= 1500, {oneLeft, shown: shown()});
    s.set_string('show', 'up');
    const otherLeft = await until(() => indicator()._up.box.visible && !indicator()._down.box.visible, 2000);
    check('show = up leaves the upload label', otherLeft >= 0, {otherLeft, shown: shown()});
    s.set_string('show', 'both');
    await until(() => indicator()._up.box.visible && indicator()._down.box.visible, 2000);

    const before = indicator().width;
    feeder.send_signal(15);
    const toDash = await until(isDash, 5000);
    await stopFeeder(feeder);
    const dashWidth = indicator().width;
    await panelShot('bar-recorder-gone');
    feeder = spawnFeeder(trace([['wlp0s20f3', 'wifi', [[1234567, 45600]]]], 120));
    const back = await until(() => !isDash(), 5000);
    results.measured.client = {appeared, ticks, oneLeft, toDash, back, widthBefore: before, widthWithDash: dashWidth};
    check('recorder stopped: dashes within 2 s', toDash >= 0 && toDash <= 2000, toDash);
    check('recorder started again: speeds within 2 s', back >= 0 && back <= 2000, back);
    check('dashes keep the same width', Math.abs(before - dashWidth) < 0.5, [before, dashWidth]);
    return feeder;
}

// 3.6: the width test in one unit family, and one show setting.
async function widthRun(family, show = 'both', label = family) {
    const s = settings();
    s.set_string('unit-family', family);
    s.set_string('show', show);
    s.set_uint('update-interval-ms', 500);
    const feeder = spawnFeeder(trace([['wlp0s20f3', 'wifi', WTEST]], 4));
    await until(() => !isDash(), 5000);
    await sleep(800); // the slots are fitted once the properties arrive
    // The content's width: what the slots control. The button's own width
    // also holds the padding the panel gives it, which the Shell trims for
    // every button when the bar is crowded (at 125% text on this 1280-pixel
    // screen, whenever the clock's text changes); it is recorded, not checked.
    const content = () => indicator().get_first_child();
    const widths = new Set();
    const buttonWidths = new Set();
    const states = new Set();
    let alignOff = 0;
    let overflow = 0;
    const sticksOut = dir => Math.max(
        dir.num.get_preferred_width(-1)[1] - dir.numSlot.width,
        dir.unit.get_preferred_width(-1)[1] - dir.unitSlot.width);
    const rightEdgeOff = dir => {
        if (!dir.box.visible)
            return 0;
        const [sx] = dir.numSlot.get_transformed_position();
        const [tx] = dir.num.clutter_text.get_transformed_position();
        // The layout is in device pixels: at 200% every extent is doubled.
        const [, logical] = dir.num.clutter_text.get_layout().get_pixel_extents();
        const scale = dir.num.clutter_text.get_resource_scale() || 1;
        return Math.abs(sx + dir.numSlot.width - (tx + (logical.x + logical.width) / scale));
    };
    const end = now() + 6500; // more than one pass of the 11 steps at 500 ms
    let tookShot = false;
    let previous = null;
    let aligned = 0;
    while (now() < end) {
        widths.add(content().width.toFixed(2));
        buttonWidths.add(indicator().width.toFixed(2));
        const current = shown();
        states.add(current);
        // Positions are read once the text has stayed the same for a poll,
        // so the label has been laid out again since it changed.
        if (current === previous) {
            alignOff = Math.max(alignOff, rightEdgeOff(indicator()._down), rightEdgeOff(indicator()._up));
            overflow = Math.max(overflow, sticksOut(indicator()._down), sticksOut(indicator()._up));
            aligned++;
        }
        previous = current;
        if (!tookShot && show === 'both' && /↓ 999 /.test(current ?? '')) {
            await panelShot(`bar-${label}-widest`);
            tookShot = true;
        }
        await sleep(20);
    }
    slotFitCheck(label);
    await stopFeeder(feeder);
    const run = {family, show, widths: [...widths], buttonWidths: [...buttonWidths], states: states.size,
        numberAlignOffPx: alignOff,
        overflowPx: overflow, alignmentSamples: aligned, samples: [...states]};
    results.measured[`width-${label}`] = run;
    check(`${label}: the speeds keep one width across ${states.size} states`, widths.size === 1 && states.size >= 8,
        run.widths);
    check(`${label}: numbers sit at the right of their slot`, alignOff <= 1.5, alignOff);
    check(`${label}: no number or unit is wider than its slot`, overflow <= 0.5, overflow);
}

async function widthRuns() {
    const iface = new Gio.Settings({schema_id: 'org.gnome.desktop.interface'});
    const textScales = SCALE === 1 ? [1.0, 0.77, 1.25] : [1.0];
    for (const textScale of textScales) {
        iface.set_double('text-scaling-factor', textScale);
        await sleep(500);
        for (const family of ['bytes', 'binary-bytes', 'bits'])
            await widthRun(family, 'both', `${family} at text ${textScale}`);
    }
    iface.set_double('text-scaling-factor', 1.0);
    await sleep(500);
    for (const show of ['down', 'up'])
        await widthRun('bytes', show, `bytes, show ${show}`);
    const s = settings();
    s.set_string('unit-family', 'bytes');
    s.set_string('show', 'both');
    s.set_uint('update-interval-ms', 1000);
}

// 3.5: leaks across disable and enable.
async function cycleRun(rounds) {
    const manager = Main.extensionManager;
    const count = () => ({right: Main.panel._rightBox.get_n_children(), ui: Main.uiGroup.get_n_children()});
    const before = count();
    let slowest = 0;
    for (let i = 0; i < rounds; i++) {
        manager.disableExtension(UUID);
        const off = await until(() => manager.lookup(UUID)?.state === ExtensionState.INACTIVE, 3000);
        manager.enableExtension(UUID);
        const on = await until(() => manager.lookup(UUID)?.state === ExtensionState.ACTIVE && indicator(), 3000);
        if (off < 0 || on < 0) {
            check(`round ${i + 1} of disable and enable finished`, false, {off, on});
            return;
        }
        slowest = Math.max(slowest, off, on);
    }
    const after = count();
    const live = await until(() => !isDash(), 3000);
    results.measured.cycles = {rounds, before, after, slowestMs: slowest, speedsBackMs: live};
    check(`${rounds} rounds leave no extra actor in the bar or the stage`,
        before.right === after.right && before.ui === after.ui, {before, after});
    check('speeds come back after the rounds', live >= 0, live);
}

function virtualInput() {
    const seat = Clutter.get_default_backend().get_default_seat();
    const pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    const keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    return {
        move: (x, y) => pointer.notify_absolute_motion(GLib.get_monotonic_time(), x, y),
        press: () => {
            pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY, Clutter.ButtonState.PRESSED);
            pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY, Clutter.ButtonState.RELEASED);
        },
        key: keyval => {
            keyboard.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.PRESSED);
            keyboard.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.RELEASED);
        },
    };
}

const centre = actor => {
    const [x, y] = actor.get_transformed_position();
    return [x + actor.width / 2, y + actor.height / 2];
};

async function aimAtButton() {
    const ind = indicator();
    await until(() => ind.has_allocation() && ind.width > 0 &&
        !Number.isNaN(ind.get_transformed_position()[0]), 3000);
    await sleep(200);
    const [ix, iy] = ind.get_transformed_position();
    return [ix + ind.width / 2, iy + ind.height / 2];
}

// 3.3 and 0.9: the card on hover and on click.
async function hoverRun() {
    const {move, press, key} = virtualInput();
    const ind = indicator();
    const over = await aimAtButton();
    const away = [screen().width / 2, screen().height * 0.8];
    move(...away);
    await sleep(300);
    if (Main.overview.visible) {
        Main.overview.hide();
        await until(() => !Main.overview.visible && !Main.overview.animationInProgress, 5000);
    }
    const grabBefore = global.stage.get_grab_actor();
    check('nothing holds a grab before the hover test', grabBefore === null, String(grabBefore));
    move(...over);
    check('the pointer is over the button', await until(() => ind.hover, 1000) >= 0);
    const opened = await until(() => ind._hoverMenu.isOpen, 3000);
    check('resting on the speeds opens the card after about 300 ms', opened >= 250 && opened <= 800, opened);
    check('the hover card takes no input grab', global.stage.get_grab_actor() === grabBefore,
        String(global.stage.get_grab_actor()));
    await sleep(600);
    await menuShot('card-hover', ind._hoverMenu);

    const [mx, my] = ind._hoverMenu.actor.get_transformed_position();
    move(mx + ind._hoverMenu.actor.width / 2, my + 120);
    await sleep(800);
    check('the card stays open while the pointer is inside it', ind._hoverMenu.isOpen);
    move(...away);
    const closed = await until(() => !ind._hoverMenu.isOpen, 3000);
    check('leaving closes the card after about 400 ms', closed >= 350 && closed <= 1000, closed);

    // A click elsewhere reaches its target while the hover card is open.
    move(...over);
    await until(() => ind._hoverMenu.isOpen, 3000);
    const clock = Main.panel.statusArea.dateMenu;
    move(...centre(clock));
    press();
    const clockOpened = await until(() => clock.menu.isOpen, 1000);
    check('a click on the clock opens its menu while the hover card is open', clockOpened >= 0, clockOpened);
    key(Clutter.KEY_Escape);
    await until(() => !clock.menu.isOpen, 1000);
    move(...away);
    await until(() => !ind._hoverMenu.isOpen, 3000);
    await sleep(300);

    for (let i = 0; i < 100; i++) {
        move(...over);
        await sleep(30);
        move(...away);
        await sleep(30);
    }
    await sleep(1200);
    check('100 quick passes leave no card behind', !ind._hoverMenu.isOpen && !ind._hoverMenu.actor.visible);

    move(...over);
    await sleep(100);
    press();
    const clicked = await until(() => ind.menu.isOpen, 3000);
    check('a click opens the card', clicked >= 0, clicked);
    check('the clicked card is the panel menu, with a grab', global.stage.get_grab_actor() !== null);
    await sleep(700);
    check('the hover card is not open as well', !ind._hoverMenu.isOpen);
    await menuShot('card-click-dark', ind.menu);
    results.measured.hover = {openMs: opened, closeMs: closed, clickMs: clicked};

    // The clicked card works from the keyboard: the picker's rows and the
    // app's two rows take focus; the figures do not.
    const focusedRow = () => {
        const focus = global.stage.get_key_focus();
        return ind.menu._getMenuItems().flatMap(i => (i._getMenuItems ? i._getMenuItems() : [i]))
            .find(i => i === focus)?.label?.text ?? null;
    };
    key(Clutter.KEY_Down);
    const down = await until(() => focusedRow() !== null, 1000);
    const first = focusedRow();
    key(Clutter.KEY_Down);
    await until(() => focusedRow() !== first, 1000);
    const second = focusedRow();
    check('arrow keys move through the card\'s rows', down >= 0 && first !== second && second !== null,
        {first, second});

    const iface = new Gio.Settings({schema_id: 'org.gnome.desktop.interface'});
    iface.set_string('color-scheme', 'prefer-light');
    await sleep(1500);
    await menuShot('card-click-light', ind.menu);
    await panelShot('bar-light');
    iface.set_string('color-scheme', 'prefer-dark');
    await sleep(800);

    key(Clutter.KEY_Escape);
    const shut = await until(() => !ind.menu.isOpen, 3000);
    check('Esc closes the clicked card', shut >= 0, shut);
    await sleep(200);
    press();
    await until(() => ind.menu.isOpen, 3000);
    press();
    const shut2 = await until(() => !ind.menu.isOpen, 3000);
    check('a second click closes it', shut2 >= 0, shut2);

    // With the setting off, only a click opens it.
    settings().set_boolean('card-open-on-hover', false);
    await until(() => ind._client.property('OpenOnHover', true) === false, 2000);
    move(...away);
    await sleep(300);
    move(...over);
    await sleep(900);
    check('with hover off, resting on the speeds opens nothing', !ind._hoverMenu.isOpen && !ind.menu.isOpen);
    press();
    check('with hover off, a click still opens the card', await until(() => ind.menu.isOpen, 3000) >= 0);
    key(Clutter.KEY_Escape);
    await until(() => !ind.menu.isOpen, 3000);
    settings().set_boolean('card-open-on-hover', true);
    move(...away);
    await sleep(300);
}

/** The texts a card shows, in order. */
function cardTexts(card) {
    const rows = card._table.get_children().map(row => row.get_children().map(c =>
        (c instanceof St.Label ? c.text : c.get_children().filter(x => x instanceof St.Label).map(x => x.text).join(''))));
    return {today: [card._todayDown.text, card._todayUp.text], rows,
        days: card._dayLabels.get_children().map(l => l.text)};
}

// 3.3: the card's figures, the picker, and the app's buttons.
async function cardRun() {
    const s = settings();
    s.set_uint('update-interval-ms', 1000);
    // Two networks with different speeds, so the picker's effect shows.
    const feeder = spawnFeeder(trace([['wlp0s20f3', 'wifi', [[2.26 * M, 410 * K]]],
        ['enp7s0f1', 'ethernet', [[77 * K, 5 * K]]]], 120));
    // All is both: 2.26 MB/s + 77 kB/s, 410 kB/s + 5 kB/s.
    await until(() => shown() === '↓ 2.34 MB/s  ↑ 415 kB/s', 6000);
    await sleep(2500);
    const {press, key, move} = virtualInput();
    const ind = indicator();
    const over = await aimAtButton();
    move(...over);
    await sleep(100);
    press();
    await until(() => ind.menu.isOpen, 3000);
    await sleep(800);
    const card = await panelCall('GetCard');
    const [todayDown, todayUp, days, totalDown, totalUp] = card;
    const texts = cardTexts(ind._card);
    results.measured.card = {texts, getCard: card};
    const want = {
        today: [`↓ ${todayDown}`, `↑ ${todayUp}`],
        days: days.map(d => d[1]),
        rows: [['', 'Download', 'Upload'], ...days.map(d => [d[0], d[2], d[3]]), ['Total', totalDown, totalUp]],
    };
    // The recorder may tick between the card's fetch and this one: compare
    // the parts that cannot change within a second, then today's row loosely.
    check('the card shows the recorder\'s seven days', JSON.stringify(texts.days) === JSON.stringify(want.days) &&
        JSON.stringify(texts.rows.slice(0, 7)) === JSON.stringify(want.rows.slice(0, 7)), {texts, want});
    check('the card\'s today has download and upload', texts.today[0].startsWith('↓ ') && texts.today[1].startsWith('↑ ') &&
        /MB|GB/.test(texts.today[0]), texts.today);
    check('the last row is today, in bold', texts.rows[7][0] === 'Today' &&
        ind._card._table.get_child_at_index(7).has_style_class_name('netglance-row-now'), texts.rows[7]);
    const sources = ind._card._sources._getMenuItems();
    const names = sources.map(i => i.label.text);
    check('the picker lists All, Wi-Fi and Ethernet', JSON.stringify(names) === JSON.stringify(['All Networks', 'Wi-Fi', 'Ethernet']),
        names);
    check('All is marked as the one shown', sources[0]._ornament === 1 && sources.slice(1).every(i => i._ornament === 0), sources.map(i => i._ornament));
    await menuShot('card-figures', ind.menu);

    // Choosing Ethernet changes the bar within one interval.
    const ethernet = sources.find(i => i.label.text === 'Ethernet');
    const picked = now();
    ethernet.activate(Clutter.get_current_event());
    const changed = await until(() => shown() === '↓ 77.0 kB/s  ↑ 5.00 kB/s', 3000);
    check('choosing a network changes the bar within one interval', changed >= 0 && changed <= 1500,
        {changed, shown: shown(), since: Math.round(now() - picked)});
    // And the choice is kept in the settings, for the next start.
    check('the choice is saved', settings().get_string('source') === 'iface:enp7s0f1', settings().get_string('source'));
    await sleep(500);
    // Back to All, from a freshly opened card.
    move(...over);
    press();
    await until(() => ind.menu.isOpen, 3000);
    await sleep(600);
    const marked = ind._card._sources._getMenuItems().find(i => i._ornament === 1)?.label.text;
    check('the opened card marks the network the bar shows', marked === 'Ethernet', marked);
    ind._card._sources._getMenuItems()[0].activate(Clutter.get_current_event());
    await until(() => shown() === '↓ 2.34 MB/s  ↑ 415 kB/s', 3000);

    // The app's buttons do nothing harmful while the app does not exist.
    move(...over);
    press();
    await until(() => ind.menu.isOpen, 3000);
    await sleep(300);
    ind._card._history.activate(Clutter.get_current_event());
    await sleep(500);
    check('Open History without the app leaves the Shell as it was', !ind.menu.isOpen && indicator() === ind);
    move(...over);
    press();
    await until(() => ind.menu.isOpen, 3000);
    ind._card._settings.activate(Clutter.get_current_event());
    await sleep(500);
    check('Settings without the app leaves the Shell as it was', !ind.menu.isOpen && indicator() === ind);
    key(Clutter.KEY_Escape);
    move(screen().width / 2, screen().height * 0.8);
    await sleep(300);
    return feeder;
}

// 3.4: not recording, an update, a problem with the history.
async function stateRun(feeder) {
    const {press, key, move} = virtualInput();
    const ind = indicator();
    const over = await aimAtButton();
    const openCard = async () => {
        move(...over);
        press();
        await until(() => ind.menu.isOpen, 3000);
        await sleep(600);
    };
    const closeCard = async () => {
        key(Clutter.KEY_Escape);
        await until(() => !ind.menu.isOpen, 3000);
        move(screen().width / 2, screen().height * 0.8);
        await sleep(300);
    };
    const card = ind._card;

    // An update: the recorder knows a newer contract than the extension.
    ind._client._proxy.set_cached_property('ApiVersion', new GLib.Variant('u', 2));
    await openCard();
    check('a newer recorder asks for a log out', card._noteItem.visible &&
        card._noteText.text === 'Log out and back in to finish updating Netglance.', card._noteText.text);
    await menuShot('card-state-update', ind.menu);
    await closeCard();
    ind._client._proxy.set_cached_property('ApiVersion', new GLib.Variant('u', 1));

    // Not recording.
    await stopFeeder(feeder);
    await until(isDash, 3000);
    await openCard();
    check('not recording: the card says so', card._noteItem.visible && card._noteTitle.text === 'Netglance is not recording' &&
        card._startButton.visible && !card._todayItem.visible, card._noteTitle.text);
    await menuShot('card-state-off', ind.menu);
    // Start Recording asks the bus to start the recorder; this private bus
    // has no service file, so nothing starts and nothing breaks.
    card._startButton.emit('clicked', 1);
    await sleep(500);
    check('Start Recording without a service file leaves the Shell as it was', indicator() === ind);
    await closeCard();

    // A problem: a history folder that cannot be written.
    const data = `${OUT}/data-readonly`;
    GLib.mkdir_with_parents(data, 0o500);
    const broken = spawnFeeder(trace([['wlp0s20f3', 'wifi', [[1 * M, 10 * K]]]], 60), {data});
    await until(() => !isDash(), 6000);
    await until(() => ind._client.property('Notice', '') !== '', 3000);
    await openCard();
    const notice = card._noteText.text;
    check('a history problem shows one line in the card', card._noteItem.visible &&
        notice === 'History cannot be saved because its folder cannot be written. Speeds still work.', notice);
    check('with a problem the figures still show', card._todayItem.visible);
    await menuShot('card-state-notice', ind.menu);
    await closeCard();
    await stopFeeder(broken);
    GLib.spawn_command_line_sync(`chmod 700 ${data}`);
}

// 0.9: lock and unlock. The extension runs only in the user session, so it
// is switched off while the screen is locked and on again afterwards.
async function lockRun() {
    const shield = Main.screenShield;
    if (!shield) {
        results.measured.lock = 'this Shell has no lock screen';
        return;
    }
    const count = () => ({right: Main.panel._rightBox.get_n_children(), ui: Main.uiGroup.get_n_children()});
    const before = count();
    shield.lock(false);
    const locked = await until(() => Main.sessionMode.isLocked, 5000);
    const off = await until(() => Main.extensionManager.lookup(UUID)?.state !== ExtensionState.ACTIVE, 5000);
    if (locked < 0) {
        results.measured.lock = {locked, note: 'the headless Shell did not lock'};
        return;
    }
    shield.deactivate(false);
    const unlocked = await until(() => !Main.sessionMode.isLocked, 5000);
    const on = await until(() => Main.extensionManager.lookup(UUID)?.state === ExtensionState.ACTIVE && indicator(), 5000);
    await sleep(800);
    const after = count();
    const live = await until(() => !isDash(), 3000);
    results.measured.lock = {locked, off, unlocked, on, before, after, live};
    check('locking switches the extension off', off >= 0, {locked, off});
    check('unlocking brings it back, with speeds', unlocked >= 0 && on >= 0 && live >= 0, {unlocked, on, live});
    check('nothing is left over after lock and unlock', before.right === after.right && before.ui === after.ui,
        {before, after});
}

// The Shell's own CPU time, with and without the extension.
async function cpuRun(seconds) {
    const cpu = () => {
        const [, bytes] = GLib.file_get_contents('/proc/self/stat');
        const fields = new TextDecoder().decode(bytes).split(') ')[1].split(' ');
        return Number(fields[11]) + Number(fields[12]); // utime + stime, in clock ticks
    };
    const measure = async () => {
        const c0 = cpu(), t0 = now();
        await sleep(seconds * 1000);
        return {ticks: cpu() - c0, ms: Math.round(now() - t0)};
    };
    const withExt = await measure();
    Main.extensionManager.disableExtension(UUID);
    await until(() => Main.extensionManager.lookup(UUID)?.state === ExtensionState.INACTIVE, 3000);
    const without = await measure();
    Main.extensionManager.enableExtension(UUID);
    await until(() => indicator() !== null, 3000);
    results.measured.cpu = {seconds, withExtension: withExt, without, ticksPerSecond: 100};
}

export async function run() {
    try {
        await runChecks();
    } finally {
        // Never leave a recorder behind, even when a check throws.
        for (const proc of [...feeders])
            await stopFeeder(proc);
    }
}

async function runChecks() {
    // The Shell's perf helper quits by itself when idle; without this the
    // Shell's closing call to it fails and the run ends with an error.
    await Scripting.disableHelperAutoExit();
    // A pointer left in the top-left corner would open the overview, which is
    // modal. These settings live in the run's private folder.
    new Gio.Settings({schema_id: 'org.gnome.desktop.interface'}).set_boolean('enable-hot-corners', false);
    check('the recorder path is set', FEEDER && GLib.file_test(FEEDER, GLib.FileTest.IS_EXECUTABLE), FEEDER);
    check('the output folder is set', OUT && GLib.file_test(OUT, GLib.FileTest.IS_DIR), OUT);
    check('the recorder\'s schema is available', Gio.SettingsSchemaSource.get_default()?.lookup(SCHEMA ?? '', true) !== null,
        SCHEMA);
    const active = await until(() => Main.extensionManager.lookup(UUID)?.state === ExtensionState.ACTIVE && indicator(), 10000);
    check('the extension is active after start-up', active >= 0, Main.extensionManager.lookup(UUID)?.state);
    if (results.checks.every(c => c.ok) && SCALE !== 1)
        await setScale(SCALE);
    results.measured.panel = {height: Main.panel.height, screen: screen(), scale: global.display.get_monitor_scale(0)};
    const placed = await until(() => indicator()?.has_allocation() && indicator().width > 0, 5000);
    await sleep(500);
    check('the button has a place in the bar', placed >= 0, placed);
    const box = Main.panel._rightBox;
    check('the button sits at the left end of the system area', box.get_child_at_index(0) === indicator().container,
        box.get_children().map(c => c.constructor?.name));

    if (results.checks.every(c => c.ok)) {
        let feeder = await clientRun();
        await stopFeeder(feeder);
        await widthRuns();
        feeder = await cardRun();
        await stateRun(feeder);
        feeder = spawnFeeder(trace([['wlp0s20f3', 'wifi', [[1234567, 45600]]]], 600));
        await until(() => !isDash(), 6000);
        await hoverRun();
        await cycleRun(50);
        await lockRun();
        if (SCALE === 1)
            await cpuRun(Number(GLib.getenv('NETGLANCE_CPU_SECONDS') ?? '30'));
        await stopFeeder(feeder);
    }

    const failed = results.checks.filter(c => !c.ok);
    results.passed = results.checks.length - failed.length;
    results.failed = failed.length;
    GLib.file_set_contents(`${OUT}/results.json`, JSON.stringify(results, null, 2));
    if (failed.length)
        throw new Error(`${failed.length} check(s) failed: ${failed.map(c => c.name).join('; ')}`);
}
