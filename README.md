<img src="data/icons/io.github.bhagyajitjagdev.Netglance.svg" width="96" alt="">

# Netglance

Network speed in the GNOME top bar, with a usage history. Glance at the top of the screen to see how fast data is moving right now; hover over the speeds for today and the last seven days; open the app for every day, week, month and year since you installed it. Built with Rust, GTK 4 and libadwaita for GNOME on Fedora.

![Usage by day, with the speed right now](data/screenshots/week.png)

## Features

- **Speeds in the top bar**: download and upload, updated every second, in kB/s and MB/s, KiB/s, or bits if you prefer. Show both, or only one.
- **A card on hover or click**: today's usage, the last seven days as a chart and a table, and which network the bar shows.
- **A history window**: usage by day, week, month and year, with the speed over the last five minutes; step back through time, or pick a day from the calendar.
- **Every network, or one device**: Wi-Fi, Ethernet and USB tethering are added up in **All networks**. VPNs are listed on their own and left out of the total, because their traffic already crosses your Wi-Fi or Ethernet; Docker and virtual machine interfaces are ignored. Devices you have unplugged keep their history.
- **Export** a period as CSV (for a spreadsheet) or JSON (for scripts).
- **Private**: Netglance never connects to the internet. It counts bytes; it never looks at what they contain.

| A month | Preferences |
|---|---|
| ![](data/screenshots/month.png) | ![](data/screenshots/preferences.png) |

## Where it runs

Fedora 44 and newer with **GNOME 50 or 51**. The speeds in the top bar come from a small GNOME Shell extension, packaged separately; it shows what the recorder reports and does nothing else. NetworkManager, when present, gives Wi-Fi networks their names; nothing else is required.

## Install

### Fedora (Copr)

```sh
sudo dnf copr enable bhagyajitjagdev/netglance
sudo dnf install netglance
```

This also installs the top bar extension (`gnome-shell-extension-netglance`). Then **log out and back in once**: GNOME Shell loads a newly installed extension only at login. Open **Netglance** from the app grid and click **Turn On** in its banner (or turn on Netglance in the Extensions app). Recording starts by itself at login from then on.

Updates arrive with the rest of your system.

### From source

You need Rust 1.92 or newer, GTK 4.20 and libadwaita 1.9 with their development files, and Python 3:

```sh
make install PREFIX=$HOME/.local
```

This installs the app, the recorder (as a systemd user service, enabled and started) and the extension under `~/.local`. Log out and back in, then `gnome-extensions enable netglance@bhagyajitjagdev.github.io`. `make uninstall` removes it all again, except your history.

## What is counted

Netglance counts what your network card counts: every byte of every packet, including the headers that carry it. A file's size counts only its contents, so a download shows up about 5 percent larger than the file: each packet carries up to 1,448 bytes of the file and about 66 bytes of headers over IPv4 (a little more over IPv6), and encryption adds a little more. Measured here: a 1,073,741,824-byte file came out as 1,132.8 MB received, and the kernel's own counters agreed with Netglance to within 0.001 percent.

Your provider may count differently: at their own equipment, rounded, and including traffic Netglance cannot see, such as other devices on your network. Netglance counts this computer only.

A small background service, the recorder, reads the counters every second while the top bar shows them (or at the interval you choose in Preferences), and every 5 seconds otherwise. It keeps counting while you are logged in, even with no window open, and saves to disk once a minute and before the computer sleeps or shuts down. Bytes that cross the network while you are logged out are counted at your next login, as long as the computer has not restarted.

## Your data

Everything stays on this computer, in `~/.local/share/netglance/history.sqlite3` (an SQLite database you can open with any SQLite tool). Detailed 5-minute figures are kept for 400 days by default; daily totals are kept for ever. Wi-Fi network names are stored with your usage; turn **Store Network Names** off in Preferences if you would rather they were not.

- **Export**: in the app, the menu, then **Export Usage…** (`Ctrl+E`): a network, a period, a detail (5 minutes, hour, day or month) and CSV or JSON.
- **Back up**: copy the folder `~/.local/share/netglance/` while the recorder is stopped (`systemctl --user stop netglance-recorder`, then start it again), or use any SQLite backup tool, which is safe while it runs.
- **Clear**: Preferences, History, **Clear History…**. A backup is made in `~/.local/share/netglance/backup/` first.
- Uninstalling leaves the history where it is; delete the folder to remove it.

## Building and testing

`make gate` runs the format check, clippy and the tests. `make ui-dump` draws every screen of the app into `target/ui-dump/` in a private headless compositor, and `make ext-check` runs the extension's checks in a private headless GNOME Shell; nothing appears on your desktop. `make test-ns` and `make failure-drill` run the recorder against real kernel counters, a full disk and a damaged history inside private namespaces.

## License

MIT. See [LICENSE](LICENSE).
