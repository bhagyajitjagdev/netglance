// Netglance top bar
//
// Shows the speeds the Netglance recorder reports, and a card with the last
// seven days. It holds no logic and no settings: everything comes from the
// recorder over D-Bus (client.js), already formatted.
//
// SPDX-License-Identifier: MIT

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

import {Indicator} from './indicator.js';

export default class NetglanceExtension extends Extension {
    enable() {
        this._indicator = new Indicator();
        // Index 0 of the right box: the left end of the system area.
        Main.panel.addToStatusArea(this.uuid, this._indicator, 0, 'right');
    }

    // Synchronous, as GNOME 51 requires: everything made in enable() goes.
    disable() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
