// Automated checks of the Netglance proof extension (tasks 0.8 to 0.10).
//
// Runs inside a headless GNOME Shell started by tools/headless.sh with
// HEADLESS_SHELL_SCRIPT set to this file, so it can see the panel and the
// extension directly. It starts and stops the feeder itself
// ($NETGLANCE_FEEDER), writes results.json and screenshots into
// $NETGLANCE_CHECK_DIR, and throws when a check fails, which makes the Shell
// exit with an error. Exported names must not contain underscores: the Shell
// treats such exports as performance event handlers.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
import {ExtensionState} from 'resource:///org/gnome/shell/misc/extensionUtils.js';

export const METRICS = {};

const UUID = 'netglance-proof@bhagyajitjagdev.github.io';
const FEEDER = GLib.getenv('NETGLANCE_FEEDER');
const OUT = GLib.getenv('NETGLANCE_CHECK_DIR');
// full: every check. shots: only the screenshots, at NETGLANCE_SCALE.
const MODE = GLib.getenv('NETGLANCE_CHECK_MODE') ?? 'full';
const SCALE = Number(GLib.getenv('NETGLANCE_SCALE') ?? '1');
const SUFFIX = SCALE === 1 ? '' : `-${SCALE}x`;
const DASH = '–';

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
    return i ? `↓ ${i._down.num.text} ${i._down.unit.text}  ↑ ${i._up.num.text} ${i._up.unit.text}` : null;
}
const isDash = () => indicator()?._down.num.text === DASH;

const feeders = new Set();

function spawnFeeder(args) {
    const proc = Gio.Subprocess.new([FEEDER, ...args],
        Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_SILENCE);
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
    const i = indicator();
    const [x] = i.get_transformed_position();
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

// Task 0.8: each slot is as wide as its widest sample, no more and no less.
async function slotFitCheck(label) {
    const ind = indicator();
    const props = await new Promise(resolve => Gio.DBus.session.call(
        'io.github.bhagyajitjagdev.Netglance.Devel.Spike', '/io/github/bhagyajitjagdev/Netglance/Devel/Spike',
        'org.freedesktop.DBus.Properties', 'GetAll', new GLib.Variant('(s)', ['io.github.bhagyajitjagdev.Netglance.Panel1']),
        null, Gio.DBusCallFlags.NO_AUTO_START, 2000, null,
        (c, res) => resolve(c.call_finish(res).recursiveUnpack()[0])));
    const dir = ind._down;
    const want = {
        num: Math.max(...[...props.NumberSamples, DASH].map(t => freshWidth(dir, 'netglance-text netglance-num', t))),
        unit: Math.max(...[...props.UnitSamples, DASH].map(t => freshWidth(dir, 'netglance-text netglance-unit', t))),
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

// Task 0.9: sets the virtual monitor's scale, through Mutter's own interface
// on the private bus (a 200% screen needs a 2560x1440 monitor).
async function setScale(scale) {
    try {
        const [serial, monitors] = (await displayConfig('GetCurrentState', null)).deepUnpack();
        const [[connector], modes] = monitors[0];
        const current = modes.find(m => m[6]['is-current']?.unpack()) ?? modes[0];
        const config = new GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})',
            [serial, 1, [[0, 0, scale, 0, true, [[connector, current[0], {}]]]], {}]);
        // GNOME asks whether to keep the new settings, in a modal dialog that
        // reverts them after a countdown. Wait for its signal, then answer
        // the dialog as "Keep Changes" would.
        let asked = false;
        const id = global.window_manager.connect('confirm-display-change', () => (asked = true));
        await displayConfig('ApplyMonitorsConfig', config);
        const took = await until(() => global.display.get_monitor_scale(0) === scale, 5000);
        const askedMs = await until(() => asked, 2000);
        global.window_manager.disconnect(id);
        const findDialog = () => Main.layoutManager.modalDialogGroup.get_children()
            .find(d => d.constructor?.name === 'DisplayChangeDialog');
        const shownMs = askedMs < 0 ? -1 : await until(() => findDialog(), 3000);
        findDialog()?._onSuccess();
        const closedMs = await until(() => !findDialog(), 3000);
        results.measured.displayChange = {askedMs, shownMs, closedMs};
        // A temporary change asks nothing; a dialog, if one came, must be gone.
        check('no display-change dialog is left open', closedMs >= 0, {askedMs, shownMs, closedMs});
        check(`the monitor runs at ${scale * 100}%`, took >= 0, {connector, mode: current[0], supported: current[5]});
    } catch (e) {
        check(`the monitor runs at ${scale * 100}%`, false, e.message);
    }
}

// Task 0.8: the width test in one unit family.
async function widthRun(family) {
    const feeder = spawnFeeder(['--sequence', family, '--interval-ms', '200']);
    const appeared = await until(() => !isDash(), 5000);
    await sleep(500); // the slots are fitted once the properties arrive
    const widths = new Set();
    const states = new Set();
    // How far the number's right edge strays from its slot's right edge, and
    // how far any text sticks out of its slot (it would be cut off).
    let alignOff = 0;
    let overflow = 0;
    const sticksOut = dir => Math.max(
        dir.num.get_preferred_width(-1)[1] - dir.numSlot.width,
        dir.unit.get_preferred_width(-1)[1] - dir.unitSlot.width);
    const rightEdgeOff = dir => {
        const [sx] = dir.numSlot.get_transformed_position();
        const [tx] = dir.num.clutter_text.get_transformed_position();
        const [, logical] = dir.num.clutter_text.get_layout().get_pixel_extents();
        return Math.abs(sx + dir.numSlot.width - (tx + logical.x + logical.width));
    };
    const end = now() + 3000; // longer than one pass of the 11 steps
    let tookShot = false;
    let previous = null;
    let aligned = 0;
    while (now() < end) {
        widths.add(indicator().width.toFixed(2));
        const current = shown();
        states.add(current);
        // Text positions are read only once the text has stayed the same for
        // a poll, so the label has been laid out again since it changed.
        if (current === previous) {
            alignOff = Math.max(alignOff, rightEdgeOff(indicator()._down), rightEdgeOff(indicator()._up));
            overflow = Math.max(overflow, sticksOut(indicator()._down), sticksOut(indicator()._up));
            aligned++;
        }
        previous = current;
        if (!tookShot && /^↓ 999 \S+B\/s|^↓ 999 \S+bit\/s/.test(shown() ?? '')) {
            await panelShot(`bar-${family}-widest`);
            tookShot = true;
        }
        await sleep(20);
    }
    await slotFitCheck(family);
    await stopFeeder(feeder);
    const run = {family, appearedMs: appeared, widths: [...widths], states: states.size,
        numberAlignOffPx: alignOff, overflowPx: overflow, alignmentSamples: aligned,
        slots: [indicator()._down.numSlot.width, indicator()._down.unitSlot.width], samples: [...states]};
    results.measured[`width-${family}`] = run;
    check(`${family}: the button keeps one width across ${states.size} states`, widths.size === 1, run.widths);
    check(`${family}: numbers sit at the right of their slot`, alignOff <= 1.5, alignOff);
    check(`${family}: no number or unit is wider than its slot`, overflow <= 0.5, overflow);
}

// Task 0.8: the feeder going away and coming back.
async function vanishRun() {
    let feeder = spawnFeeder(['--interval-ms', '1000']);
    await until(() => !isDash(), 5000);
    const before = indicator().width;
    feeder.send_signal(15);
    const toDash = await until(isDash, 5000);
    await stopFeeder(feeder);
    const dashWidth = indicator().width;
    await panelShot('bar-recorder-gone');
    feeder = spawnFeeder(['--interval-ms', '1000']);
    const back = await until(() => !isDash(), 5000);
    results.measured.vanish = {toDashMs: toDash, backMs: back, widthBefore: before, widthWithDash: dashWidth};
    check('feeder stopped: dashes within 2 s', toDash >= 0 && toDash <= 2000, toDash);
    check('feeder started again: speeds within 2 s', back >= 0 && back <= 2000, back);
    check('dashes keep the same width', Math.abs(before - dashWidth) < 0.5, [before, dashWidth]);
    return feeder;
}

// Task 0.8: leaks across disable and enable.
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

// Task 0.9: the card on hover and on click.
async function hoverRun() {
    const seat = Clutter.get_default_backend().get_default_seat();
    const pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    const move = (x, y) => pointer.notify_absolute_motion(GLib.get_monotonic_time(), x, y);
    const press = () => {
        pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY, Clutter.ButtonState.PRESSED);
        pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY, Clutter.ButtonState.RELEASED);
    };
    const keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    const key = keyval => {
        keyboard.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.PRESSED);
        keyboard.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.RELEASED);
    };
    const centre = actor => {
        const [x, y] = actor.get_transformed_position();
        return [x + actor.width / 2, y + actor.height / 2];
    };
    const itemNamed = (menu, text) => menu._getMenuItems().find(i => i.label?.text === text);
    const away = [screen().width / 2, screen().height * 0.8];
    const ind = indicator();
    // Aim only once the newest button has been placed in the bar.
    await until(() => ind.has_allocation() && ind.width > 0 &&
        !Number.isNaN(ind.get_transformed_position()[0]), 3000);
    await sleep(200);
    const [ix, iy] = ind.get_transformed_position();
    const over = [ix + ind.width / 2, iy + ind.height / 2];
    results.measured.aim = {over, button: [ix, iy, ind.width, ind.height]};

    move(...away);
    await sleep(300);
    if (Main.overview.visible) {
        Main.overview.hide();
        await until(() => !Main.overview.visible && !Main.overview.animationInProgress, 5000);
    }
    const grabBefore = global.stage.get_grab_actor();
    check('nothing holds a grab before the hover test', grabBefore === null, String(grabBefore));
    results.measured.beforeHover = {grab: String(grabBefore), modalCount: Main.modalCount,
        overview: Main.overview.visible,
        modalOwners: (Main.modalActorFocusStack ?? []).map(e => e.actor?.constructor?.name ?? String(e.actor))};
    move(...over);
    check('the pointer is over the button', await until(() => ind.hover, 1000) >= 0, results.measured.aim);
    const opened = await until(() => ind._hoverMenu.isOpen, 3000);
    check('resting on the speeds opens the card after about 300 ms', opened >= 250 && opened <= 800, opened);
    check('the hover card takes no input grab', global.stage.get_grab_actor() === grabBefore,
        String(global.stage.get_grab_actor()));
    await sleep(300);
    await menuShot('card-hover', ind._hoverMenu);

    const [mx, my] = ind._hoverMenu.actor.get_transformed_position();
    move(mx + ind._hoverMenu.actor.width / 2, my + 120);
    await sleep(800);
    check('the card stays open while the pointer is inside it', ind._hoverMenu.isOpen);

    move(...away);
    const closed = await until(() => !ind._hoverMenu.isOpen, 3000);
    check('leaving closes the card after about 400 ms', closed >= 350 && closed <= 1000, closed);

    // A row in the hover card can be clicked.
    move(...over);
    await until(() => ind._hoverMenu.isOpen, 3000);
    const row = itemNamed(ind._hoverMenu, 'Open History');
    let activated = false;
    const rowId = row.connect('activate', () => (activated = true));
    move(...centre(row));
    await sleep(150);
    press();
    await until(() => activated, 1000);
    row.disconnect(rowId);
    check('a row in the hover card can be clicked', activated);
    move(...away);
    await until(() => !ind._hoverMenu.isOpen, 3000);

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
    await sleep(500);
    check('the hover card is not open as well', !ind._hoverMenu.isOpen);
    await menuShot('card-click-dark', ind.menu);
    results.measured.hover = {openMs: opened, closeMs: closed, clickMs: clicked};

    // The clicked card works from the keyboard.
    key(Clutter.KEY_Down);
    const focusedRow = () => {
        const focus = global.stage.get_key_focus();
        return ind.menu._getMenuItems().find(i => i === focus)?.label?.text ?? null;
    };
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
    move(...away);
    await sleep(300);
}

// Task 0.9: lock and unlock. Extensions that run only in the user session
// are switched off while the screen is locked and on again afterwards.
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

// Task 0.8: the Shell's own CPU time, with and without the extension.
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
        // Never leave a feeder behind, even when a check throws.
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
    check('the feeder path is set', FEEDER && GLib.file_test(FEEDER, GLib.FileTest.IS_EXECUTABLE), FEEDER);
    check('the output folder is set', OUT && GLib.file_test(OUT, GLib.FileTest.IS_DIR), OUT);
    const active = await until(() => Main.extensionManager.lookup(UUID)?.state === ExtensionState.ACTIVE && indicator(), 10000);
    check('the extension is active after start-up', active >= 0, Main.extensionManager.lookup(UUID)?.state);
    if (results.checks.every(c => c.ok) && SCALE !== 1)
        await setScale(SCALE);
    results.measured.panel = {height: Main.panel.height, screen: screen(),
        scale: global.display.get_monitor_scale(0)};
    const placed = await until(() => indicator()?.has_allocation() && indicator().width > 0, 5000);
    await sleep(500);
    check('the button has a place in the bar', placed >= 0, placed);

    if (results.checks.every(c => c.ok) && MODE === 'full') {
        await panelShot('bar-no-recorder');
        for (const family of ['si', 'iec', 'bit'])
            await widthRun(family);
        const feeder = await vanishRun();
        await cycleRun(50);
        await hoverRun();
        await lockRun();
        await cpuRun(Number(GLib.getenv('NETGLANCE_CPU_SECONDS') ?? '30'));
        await stopFeeder(feeder);
    } else if (results.checks.every(c => c.ok)) {
        const feeder = spawnFeeder(['--interval-ms', '1000']);
        await until(() => !isDash(), 5000);
        await sleep(600);
        await slotFitCheck(`scale ${SCALE}`);
        await panelShot('bar');
        await hoverRun();
        await stopFeeder(feeder);
    }

    const failed = results.checks.filter(c => !c.ok);
    results.passed = results.checks.length - failed.length;
    results.failed = failed.length;
    GLib.file_set_contents(`${OUT}/results.json`, JSON.stringify(results, null, 2));
    if (failed.length)
        throw new Error(`${failed.length} check(s) failed: ${failed.map(c => c.name).join('; ')}`);
}
