// Netglance: the recorder, seen from the Shell.
//
// Watches the recorder's bus name and, while it is there, holds a proxy for
// Panel1, made without blocking and without starting the recorder. Every
// call is asynchronous and is cancelled when the client is destroyed.
//
// SPDX-License-Identifier: MIT

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {APP_ID, APP_PATH, BUS_NAME, OBJECT_PATH} from './constants.js';
import {HISTORY, PANEL, PANEL_XML} from './dbus.js';

/** The Panel1 version this extension knows. */
export const API_VERSION = 1;

const TIMEOUT_MS = 5000;

function cancelled(error) {
    return error instanceof GLib.Error && error.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED);
}

export class RecorderClient {
    /**
     * @param {object} on - callbacks: appeared(), vanished(), tick(texts),
     *   changed(names), historyChanged()
     */
    constructor(on) {
        this._on = on;
        // Made here, at enable, not at module scope (review rules).
        this._info = Gio.DBusNodeInfo.new_for_xml(PANEL_XML).lookup_interface(PANEL);
        this._cancellable = new Gio.Cancellable();
        this._proxy = null;
        this._proxyIds = [];
        this._historyId = Gio.DBus.session.signal_subscribe(BUS_NAME, HISTORY, 'HistoryChanged',
            OBJECT_PATH, null, Gio.DBusSignalFlags.NONE, () => this._on.historyChanged());
        this._watchId = Gio.bus_watch_name(Gio.BusType.SESSION, BUS_NAME, Gio.BusNameWatcherFlags.NONE,
            () => this._appeared(), () => this._vanished());
    }

    get running() {
        return this._proxy !== null;
    }

    /** A cached Panel1 property, unpacked, or `fallback`. */
    property(name, fallback = null) {
        const value = this._proxy?.get_cached_property(name);
        return value ? value.deepUnpack() : fallback;
    }

    _appeared() {
        Gio.DBusProxy.new(Gio.DBus.session, Gio.DBusProxyFlags.DO_NOT_AUTO_START, this._info,
            BUS_NAME, OBJECT_PATH, PANEL, this._cancellable, (_source, result) => {
                let proxy;
                try {
                    proxy = Gio.DBusProxy.new_finish(result);
                } catch (e) {
                    if (!cancelled(e))
                        console.warn(`Netglance: cannot reach the recorder: ${e.message}`);
                    return;
                }
                this._dropProxy();
                this._proxy = proxy;
                this._proxyIds = [
                    proxy.connect('g-signal', (_p, _sender, name, params) => {
                        if (name === 'Tick')
                            this._on.tick(params.deepUnpack());
                    }),
                    proxy.connect('g-properties-changed', (_p, changed) =>
                        this._on.changed(Object.keys(changed.deepUnpack()))),
                ];
                // Full rate while a bar shows the speed.
                this.call('Attach').catch(() => {});
                this._on.appeared();
            });
    }

    _vanished() {
        if (!this._proxy)
            return;
        this._dropProxy();
        this._on.vanished();
    }

    _dropProxy() {
        for (const id of this._proxyIds)
            this._proxy?.disconnect(id);
        this._proxyIds = [];
        this._proxy = null;
    }

    /** Calls a Panel1 method; resolves with the unpacked reply. */
    call(method, params = null) {
        return new Promise((resolve, reject) => {
            if (!this._proxy) {
                reject(new Error('the recorder is not running'));
                return;
            }
            this._proxy.call(method, params, Gio.DBusCallFlags.NO_AUTO_START, TIMEOUT_MS,
                this._cancellable, (proxy, result) => {
                    try {
                        resolve(proxy.call_finish(result).deepUnpack());
                    } catch (e) {
                        reject(e);
                    }
                });
        });
    }

    /** Asks the bus to start the recorder (through its service file). */
    start() {
        Gio.DBus.session.call('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
            'StartServiceByName', new GLib.Variant('(su)', [BUS_NAME, 0]), null,
            Gio.DBusCallFlags.NONE, -1, this._cancellable, (connection, result) => {
                try {
                    connection.call_finish(result);
                } catch (e) {
                    if (!cancelled(e))
                        console.warn(`Netglance: cannot start the recorder: ${e.message}`);
                }
            });
    }

    /** Opens the app at one of its actions: `show-history` or `preferences`. */
    activateApp(action) {
        Gio.DBus.session.call(APP_ID, APP_PATH, 'org.freedesktop.Application', 'ActivateAction',
            new GLib.Variant('(sava{sv})', [action, [], {}]), null, Gio.DBusCallFlags.NONE, -1,
            this._cancellable, (connection, result) => {
                try {
                    connection.call_finish(result);
                } catch (e) {
                    if (!cancelled(e))
                        console.warn(`Netglance: cannot open the app: ${e.message}`);
                }
            });
    }

    /** Synchronous: stops watching, cancels every call, says goodbye. */
    destroy() {
        if (this._proxy) {
            // Sent at once; no answer is awaited.
            this._proxy.call('Detach', null, Gio.DBusCallFlags.NO_AUTO_START, -1, null, null);
        }
        this._cancellable.cancel();
        this._dropProxy();
        Gio.bus_unwatch_name(this._watchId);
        Gio.DBus.session.signal_unsubscribe(this._historyId);
    }
}
