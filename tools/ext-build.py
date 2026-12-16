#!/usr/bin/env python3
"""Builds the Shell extension's folder for one build ID.

  tools/ext-build.py OUT_DIR APP_ID UUID NAME VERSION

Copies extension/*.js and fills in:
  metadata.json      from metadata.json.in
  constants.js       the recorder's and the app's bus names and paths
  dbus.js            the D-Bus interfaces, from data/dbus/*.xml (the files the
                     recorder's contract test keeps in step), so the extension
                     reads nothing from disk at run time
  stylesheet-dark.css, stylesheet-light.css
                     from stylesheet.css.in, one per Shell style

Standard library only.
"""

import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "extension"

# Colours per Shell style. Dark values are the mockup's; light ones follow
# GNOME's light palette (the mockup draws the Shell in dark only).
STYLES = {
    "dark": {"DIM": "#c0bfc4", "DOWN": "#62a0ea", "UP": "#e66100", "WARN": "#f8e45c",
             "RULE": "rgba(255, 255, 255, 0.14)"},
    "light": {"DIM": "#5e5c64", "DOWN": "#3584e4", "UP": "#e66100", "WARN": "#905400",
              "RULE": "rgba(0, 0, 0, 0.12)"},
}


def fill(text, values):
    for key, value in values.items():
        text = text.replace(f"@{key}@", value)
    return text


def main():
    if len(sys.argv) != 6:
        sys.exit(__doc__)
    out, app_id, uuid, name, version = Path(sys.argv[1]), *sys.argv[2:]
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    path = "/" + app_id.replace(".", "/")
    values = {"APP_ID": app_id, "UUID": uuid, "NAME": name, "VERSION": version}

    for js in sorted(SRC.glob("*.js")):
        shutil.copy(js, out / js.name)
    (out / "metadata.json").write_text(fill((SRC / "metadata.json.in").read_text(), values))

    (out / "constants.js").write_text(
        "// Written by tools/ext-build.py from the build's application ID.\n\n"
        f"export const BUS_NAME = {json.dumps(app_id + '.Recorder')};\n"
        f"export const OBJECT_PATH = {json.dumps(path + '/Recorder')};\n"
        f"export const APP_ID = {json.dumps(app_id)};\n"
        f"export const APP_PATH = {json.dumps(path)};\n"
    )

    # Panel1 whole, for the proxy; History1 by name only, for its one signal.
    # Nothing the extension does not use is shipped (review rules).
    lines = ["// Written by tools/ext-build.py from data/dbus/: the recorder's D-Bus contract.", ""]
    panel = "io.github.bhagyajitjagdev.Netglance.Panel1"
    text = (ROOT / "data" / "dbus" / f"{panel}.xml").read_text()
    lines.append(f"export const PANEL = {json.dumps(panel)};")
    lines.append(f"export const PANEL_XML = {json.dumps(text)};")
    lines.append('export const HISTORY = "io.github.bhagyajitjagdev.Netglance.History1";')
    (out / "dbus.js").write_text("\n".join(lines) + "\n")

    template = (SRC / "stylesheet.css.in").read_text()
    for style, colours in STYLES.items():
        (out / f"stylesheet-{style}.css").write_text(fill(template, colours))


if __name__ == "__main__":
    main()
