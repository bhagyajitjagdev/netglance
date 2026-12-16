#!/usr/bin/env python3
"""Netglance's version is written in three files; this keeps them in step.
Task 8.4.

  tools/version.py current           prints the version
  tools/version.py check             the three files agree and the notes are written
  tools/version.py check --released  also: no v<version> tag exists yet, and the
                                     version is higher than every v* tag
                                     (pull requests into main)
  tools/version.py bump X.Y.Z        sets X.Y.Z everywhere, with notes to fill in
  tools/version.py notes             the current version's release notes, as Markdown

Files: Cargo.toml (workspace version), packaging/netglance.spec (Version,
Release and the newest changelog entry) and data/netglance.metainfo.xml.in
(the newest <release>). The extension's version-name and the programs'
--version are filled from Cargo.toml when they are built.
"""

import re
import subprocess
import sys
import time
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CARGO = ROOT / "Cargo.toml"
SPEC = ROOT / "packaging/netglance.spec"
METAINFO = ROOT / "data/netglance.metainfo.xml.in"
PLACEHOLDER = "Describe the changes here."
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+$")


def fail(message):
    sys.exit(f"version: {message}")


def parse(version):
    return tuple(int(part) for part in version.split("."))


def read_versions():
    cargo = re.search(
        r'^\[workspace\.package\]\n(?:.*\n)*?version = "([^"]+)"',
        CARGO.read_text(),
        re.M,
    )
    spec = SPEC.read_text()
    spec_version = re.search(r"^Version:\s*(\S+)", spec, re.M)
    spec_release = re.search(r"^Release:\s*(\d+)", spec, re.M)
    changelog = re.search(r"^\* .+ - (\S+)-(\d+)$", spec, re.M)
    metainfo = re.search(r'<release version="([^"]+)"', METAINFO.read_text())
    found = {
        "Cargo.toml": cargo,
        "spec Version": spec_version,
        "spec Release": spec_release,
        "spec changelog": changelog,
        "metainfo release": metainfo,
    }
    missing = [name for name, match in found.items() if not match]
    if missing:
        fail("cannot find " + ", ".join(missing))
    return {
        "Cargo.toml": cargo.group(1),
        "packaging/netglance.spec Version": spec_version.group(1),
        "packaging/netglance.spec changelog": changelog.group(1),
        "data/netglance.metainfo.xml.in": metainfo.group(1),
    }, (spec_release.group(1), changelog.group(2))


def current():
    return read_versions()[0]["Cargo.toml"]


def check(released):
    versions, (release, changelog_release) = read_versions()
    version = versions["Cargo.toml"]
    if not VERSION_RE.match(version):
        fail(f"{version} is not X.Y.Z")
    disagree = {f: v for f, v in versions.items() if v != version}
    if disagree:
        fail(
            f"Cargo.toml says {version}, but "
            + ", ".join(f"{f} says {v}" for f, v in disagree.items())
        )
    if release != changelog_release:
        fail(f"spec Release is {release}, but its newest changelog entry is -{changelog_release}")
    for path in (SPEC, METAINFO):
        if PLACEHOLDER in path.read_text():
            fail(f"write the release notes in {path.relative_to(ROOT)}")
    if released:
        tags = subprocess.run(
            ["git", "-C", str(ROOT), "tag", "--list", "v*"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.split()
        done = [t[1:] for t in tags if VERSION_RE.match(t[1:])]
        if version in done:
            fail(f"v{version} is already released: run make bump VERSION=<higher>")
        newest = max(done, key=parse, default=None)
        if newest and parse(version) <= parse(newest):
            fail(f"{version} is not higher than the newest release, {newest}")
    print(f"version {version}: ok")


def bump(new):
    if not VERSION_RE.match(new):
        fail(f"{new} is not X.Y.Z")
    old = current()
    if parse(new) <= parse(old):
        fail(f"{new} is not higher than {old}")

    text = CARGO.read_text()
    text = re.sub(
        r'(^\[workspace\.package\]\n(?:.*\n)*?version = ")[^"]+(")',
        rf"\g<1>{new}\g<2>",
        text,
        count=1,
        flags=re.M,
    )
    CARGO.write_text(text)

    spec = SPEC.read_text()
    author = re.search(r"^\* \w{3} \w{3} \d{2} \d{4} (.+) - \S+$", spec, re.M)
    spec = re.sub(r"^(Version:\s*)\S+", rf"\g<1>{new}", spec, count=1, flags=re.M)
    spec = re.sub(r"^(Release:\s*)\d+", r"\g<1>1", spec, count=1, flags=re.M)
    entry = f"* {time.strftime('%a %b %d %Y')} {author.group(1) if author else 'Netglance'} - {new}-1\n- {PLACEHOLDER}\n\n"
    spec = spec.replace("%changelog\n", "%changelog\n" + entry, 1)
    SPEC.write_text(spec)

    meta = METAINFO.read_text()
    release = (
        f'<release version="{new}" date="{time.strftime("%Y-%m-%d")}">\n'
        f"      <description>\n"
        f"        <p>{PLACEHOLDER}</p>\n"
        f"      </description>\n"
        f"    </release>\n    "
    )
    meta = meta.replace("<release ", release + "<release ", 1)
    METAINFO.write_text(meta)

    # Cargo.lock carries the workspace crates' versions too.
    subprocess.run(["cargo", "update", "--workspace", "--offline", "--quiet"], cwd=ROOT, check=False)
    print(f"{old} -> {new}. Now write the release notes (search for \"{PLACEHOLDER}\") in:")
    print(f"  {SPEC.relative_to(ROOT)}\n  {METAINFO.relative_to(ROOT)}")


def notes():
    version = current()
    root = ET.fromstring(METAINFO.read_text())
    for release in root.iter("release"):
        if release.get("version") != version:
            continue
        lines = []
        description = release.find("description")
        for node in description if description is not None else []:
            if node.tag == "p":
                lines += ["".join(node.itertext()).strip(), ""]
            elif node.tag in ("ul", "ol"):
                lines += ["- " + "".join(li.itertext()).strip() for li in node] + [""]
        print("\n".join(lines).strip())
        return
    fail(f"no <release> for {version} in {METAINFO.relative_to(ROOT)}")


def main(argv):
    match argv:
        case ["current"]:
            print(current())
        case ["check"]:
            check(released=False)
        case ["check", "--released"]:
            check(released=True)
        case ["bump", new]:
            bump(new)
        case ["notes"]:
            notes()
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
