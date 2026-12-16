// Netglance top bar
//
// Shows the speeds the Netglance recorder reports, and a card with the last
// seven days. It holds no logic and no settings: everything comes from the
// recorder over D-Bus. The panel button and the card arrive in Phase 3.
//
// SPDX-License-Identifier: MIT

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

export default class NetglanceExtension extends Extension {
    enable() {
    }

    disable() {
    }
}
