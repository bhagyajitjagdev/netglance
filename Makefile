# Netglance build helpers. Paths are worked out from this file's location,
# so the Makefile keeps working after the project folder moves.

ROOT := $(patsubst %/,%,$(dir $(abspath $(lastword $(MAKEFILE_LIST)))))
DATA_HOME ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)
VERSION := $(shell sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$(ROOT)/Cargo.toml")

# The development build: Devel IDs everywhere, binaries run from target/debug,
# so it can sit beside the installed daily build without touching it.
DEVEL_ID       := io.github.bhagyajitjagdev.Netglance.Devel
DEVEL_NAME     := Netglance (Development)
DEVEL_PATH     := /io/github/bhagyajitjagdev/Netglance/Devel/
DEVEL_BIN      := $(ROOT)/target/debug/netglance
DEVEL_RECORDER := $(ROOT)/target/debug/netglance-recorder
DEVEL_UNIT     := netglance-recorder-devel.service
DEVEL_UUID     := netglance-devel@bhagyajitjagdev.github.io

DEVEL_DESKTOP     := $(DATA_HOME)/applications/$(DEVEL_ID).desktop
DEVEL_ICON        := $(DATA_HOME)/icons/hicolor/scalable/apps/$(DEVEL_ID).svg
DEVEL_METAINFO    := $(DATA_HOME)/metainfo/$(DEVEL_ID).metainfo.xml
DEVEL_ICON_SYM    := $(DATA_HOME)/icons/hicolor/symbolic/apps/$(DEVEL_ID)-symbolic.svg
DEVEL_BUS_SERVICE := $(DATA_HOME)/dbus-1/services/$(DEVEL_ID).Recorder.service
DEVEL_APP_SERVICE := $(DATA_HOME)/dbus-1/services/$(DEVEL_ID).service
DEVEL_SCHEMA      := $(DATA_HOME)/glib-2.0/schemas/$(DEVEL_ID).gschema.xml
DEVEL_UNIT_FILE   := $(DATA_HOME)/systemd/user/$(DEVEL_UNIT)
DEVEL_EXT         := $(DATA_HOME)/gnome-shell/extensions/$(DEVEL_UUID)
SCHEMA_DIR        := $(DATA_HOME)/glib-2.0/schemas

# Fill a template with the development build's names.
# GNOME Shell rescans icons only when a theme folder's time changes, so an
# icon replaced in place would stay cached until the next login.
TOUCH_ICONS = touch --no-create

FILL_DEVEL = sed -e 's|@APP_ID@|$(DEVEL_ID)|g' -e 's|@NAME@|$(DEVEL_NAME)|g' \
	-e 's|@BINARY@|$(DEVEL_BIN)|g' -e 's|@RECORDER@|$(DEVEL_RECORDER)|g' \
	-e 's|@BUS_NAME@|$(DEVEL_ID).Recorder|g' -e 's|@UNIT@|$(DEVEL_UNIT)|g' \
	-e 's|@SCHEMA_PATH@|$(DEVEL_PATH)|g' -e 's|@UUID@|$(DEVEL_UUID)|g' \
	-e 's|@VERSION@|$(VERSION)|g'

# The session bus and the user's systemd only notice new files after a reload.
RELOAD_BUS = gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
	--method org.freedesktop.DBus.ReloadConfig >/dev/null
RELOAD_SYSTEMD = systemctl --user daemon-reload

.PHONY: build gate bump test-ns failure-drill dist ext-zip install-check schema dbus extension extension-release ui-dump ext-check dev-install dev-uninstall install install-data uninstall

build:
	cd "$(ROOT)" && cargo build --workspace

# Run after every task: format check, clippy with warnings as errors, tests,
# and one version everywhere (tools/version.py).
gate:
	cd "$(ROOT)" && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
	python3 -I "$(ROOT)/tools/version.py" check

# Sets a new version in every file that carries it, with release notes to
# fill in: make bump VERSION=0.2.0 (given on the command line, it overrides
# the version read from Cargo.toml). Merging it into main releases it.
bump:
	@test "$(origin VERSION)" = "command line" || { echo "usage: make bump VERSION=X.Y.Z"; exit 1; }
	python3 -I "$(ROOT)/tools/version.py" bump "$(VERSION)"

# The recorder against real kernel counters inside a private user, network
# and mount namespace. Skipped where user namespaces are unavailable.
test-ns: build
	"$(ROOT)/tools/test-ns.sh"

# Task 7.7: the recorder on a full disk and on a damaged history, inside a
# private namespace, bus and compositor (tools/failure-drill.sh).
failure-drill: build
	rm -rf "$(ROOT)/target/failure-drill" && install -d "$(ROOT)/target/failure-drill/schemas"
	$(FILL_DEVEL) "$(ROOT)/data/netglance.gschema.xml.in" > "$(ROOT)/target/failure-drill/schemas/$(DEVEL_ID).gschema.xml"
	glib-compile-schemas --strict "$(ROOT)/target/failure-drill/schemas"
	APP_ID=$(DEVEL_ID) SCHEMAS="$(ROOT)/target/failure-drill/schemas" "$(ROOT)/tools/failure-drill.sh"

# Regenerates the settings schema template from the key table in
# crates/core/src/settings.rs. The gate fails while the two differ.
schema:
	cd "$(ROOT)" && cargo run -q -p netglance-core --example gen_schema > data/netglance.gschema.xml.in

# The Shell extension's folder for the development build, under target/:
# bus names and UUID written in from the build's ID, the D-Bus contract
# embedded, a stylesheet for each Shell style (tools/ext-build.py).
DEVEL_EXT_BUILD := $(ROOT)/target/extension/$(DEVEL_UUID)
extension:
	python3 -I "$(ROOT)/tools/ext-build.py" "$(DEVEL_EXT_BUILD)" "$(DEVEL_ID)" "$(DEVEL_UUID)" \
		"$(DEVEL_NAME)" "$(VERSION)"
	gnome-extensions pack --force --out-dir "$(ROOT)/target/extension" "$(DEVEL_EXT_BUILD)" \
		--extra-source=card.js --extra-source=client.js --extra-source=indicator.js \
		--extra-source=constants.js --extra-source=dbus.js >/dev/null

# The release extension's folder, for install-data.
extension-release:
	python3 -I "$(ROOT)/tools/ext-build.py" "$(REL_EXT_BUILD)" "$(RELEASE_ID)" "$(RELEASE_UUID)" \
		"Netglance" "$(VERSION)"

# Regenerates the D-Bus introspection files in data/dbus/ from the contract
# in crates/core/src/contract.rs. The gate fails while they differ.
dbus:
	cd "$(ROOT)" && cargo run -q -p netglance-core --example gen_dbus -- data/dbus

UI_SURFACES := window window-day window-month window-year window-february window-dst \
	window-narrow window-medium window-wide window-empty window-off window-notice \
	window-extension-missing window-extension-login window-extension-off \
	prefs-top-bar prefs-history prefs-networks prefs-clear export about shortcuts

# Renders every window surface with the mockup's fixture in dark and light
# (and the main one in high contrast) into target/ui-dump/, inside one
# private headless compositor: nothing appears on the desktop.
ui-dump: build
	cd "$(ROOT)" && cargo build -q -p netglance-recorder
	rm -rf "$(ROOT)/target/ui-dump" && install -d "$(ROOT)/target/ui-dump/schemas"
	$(FILL_DEVEL) "$(ROOT)/data/netglance.gschema.xml.in" > "$(ROOT)/target/ui-dump/schemas/$(DEVEL_ID).gschema.xml"
	glib-compile-schemas --strict "$(ROOT)/target/ui-dump/schemas"
	GSETTINGS_SCHEMA_DIR="$(ROOT)/target/ui-dump/schemas" \
	HEADLESS_MONITOR=1920x1080 "$(ROOT)/tools/headless.sh" sh -c 'set -e; for s in $(UI_SURFACES); do for v in dark light; do \
		"$(DEVEL_BIN)" --dump-ui $$s-$$v "$(ROOT)/target/ui-dump/$$s-$$v.png"; done; done; \
		"$(DEVEL_BIN)" --dump-ui window-hc "$(ROOT)/target/ui-dump/window-hc.png"; \
		"$(DEVEL_BIN)" --check-ui; APP_ID=$(DEVEL_ID) BIN="$(DEVEL_BIN)" sh "$(ROOT)/tools/app-check.sh"; \
		DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent NETGLANCE_DATA_DIR="$(ROOT)/target/ui-dump/recorder" \
		NETGLANCE_TRACE="$(ROOT)/crates/recorder/fixtures/trace-mockup.txt" "$(DEVEL_RECORDER)" 2>/dev/null & \
		sleep 3; "$(DEVEL_BIN)" --dump-ui window-recorder-dark "$(ROOT)/target/ui-dump/window-recorder-dark.png"; \
		kill $$!; wait; \
		"$(DEVEL_BIN)" --check-prefs; \
		python3 -I "$(ROOT)/tools/now-trace.py" "$(ROOT)/target/ui-dump/now-trace.txt"; \
		DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent NETGLANCE_DATA_DIR="$(ROOT)/target/ui-dump/recorder-check" \
		NETGLANCE_TRACE="$(ROOT)/target/ui-dump/now-trace.txt" "$(DEVEL_RECORDER)" 2>/dev/null & \
		sleep 2; st=0; "$(DEVEL_BIN)" --check-recorder "$(ROOT)/target/ui-dump/export" || st=1; kill $$!; wait; \
		python3 -I "$(ROOT)/tools/export-check.py" "$(ROOT)/target/ui-dump/export" "$(ROOT)/target/ui-dump/recorder-check" || st=1; \
		exit $$st'

# Packs the extension and runs its checks inside a private headless GNOME
# Shell (nothing appears on the desktop), fed by a fake recorder. Results and
# screenshots go to target/ext-check/. EXT_CHECK_SCALE=2 takes the screenshots
# at 200% instead of running every check; EXT_CHECK_MODE=shots does that at
# any scale. HEADLESS_DEVKIT=1 runs it in a visible devkit window instead.
# The check script and the extension it checks are written in Phase 3; the
# Phase 0 proof's script is in git (commit 542c4b0, spikes/extension/check.js).
EXT_CHECK_EXT    ?= $(DEVEL_EXT_BUILD)
EXT_CHECK_SCRIPT ?= $(ROOT)/tests/extension/check.js
EXT_CHECK_FEEDER ?= $(ROOT)/target/debug/netglance-recorder
EXT_CHECK_SCALE  ?= 1
EXT_CHECK_CPU    ?= 30
EXT_CHECK_OUT    := $(ROOT)/target/ext-check$(if $(filter-out 1,$(EXT_CHECK_SCALE)),-$(EXT_CHECK_SCALE)x)$(if $(HEADLESS_DEVKIT),-devkit)

ext-check: extension
	@test -f "$(EXT_CHECK_SCRIPT)" || { echo "ext-check: $(EXT_CHECK_SCRIPT) does not exist yet (Phase 3 writes it)"; exit 1; }
	cd "$(ROOT)" && cargo build -q -p netglance-recorder
	rm -rf "$(EXT_CHECK_OUT)" && install -d "$(EXT_CHECK_OUT)/schemas"
	python3 -I -m zipfile -e "$(EXT_CHECK_EXT).shell-extension.zip" "$(EXT_CHECK_OUT)/extension"
	$(FILL_DEVEL) "$(ROOT)/data/netglance.gschema.xml.in" > "$(EXT_CHECK_OUT)/schemas/$(DEVEL_ID).gschema.xml"
	glib-compile-schemas --strict "$(EXT_CHECK_OUT)/schemas"
	@status=0; \
	NETGLANCE_FEEDER="$(EXT_CHECK_FEEDER)" NETGLANCE_CHECK_DIR="$(EXT_CHECK_OUT)" \
	NETGLANCE_CPU_SECONDS="$(EXT_CHECK_CPU)" NETGLANCE_SCALE="$(EXT_CHECK_SCALE)" \
	NETGLANCE_SCHEMA="$(DEVEL_ID)" \
	GSETTINGS_SCHEMA_DIR="$(EXT_CHECK_OUT)/schemas" \
	HEADLESS_MONITOR="$(if $(filter-out 1,$(EXT_CHECK_SCALE)),2560x1440,1280x720)" \
	HEADLESS_SHELL_EXTENSION="$(EXT_CHECK_OUT)/extension" HEADLESS_SHELL_SCRIPT="$(EXT_CHECK_SCRIPT)" \
	HEADLESS_SHELL_LOG="$(EXT_CHECK_OUT)/shell.log" HEADLESS_TIMEOUT=600 \
	"$(ROOT)/tools/headless.sh" || status=$$?; \
	uuid=$$(sed -n 's/.*"uuid": *"\([^"]*\)".*/\1/p' "$(EXT_CHECK_OUT)/extension/metadata.json"); \
	python3 -I "$(ROOT)/tools/ext-check-report.py" "$(EXT_CHECK_OUT)" "$$uuid" "$$status"

# Installs the development build's desktop file, settings schema, recorder
# unit (not enabled) with its D-Bus activation file, and the Shell extension,
# all under ~/.local/share and pointing at target/debug. GNOME Shell sees a
# newly installed extension only after the next log out and in.
dev-install: build extension
	install -d "$(dir $(DEVEL_DESKTOP))" "$(dir $(DEVEL_BUS_SERVICE))" "$(SCHEMA_DIR)" \
		"$(dir $(DEVEL_UNIT_FILE))" "$(DEVEL_EXT)"
	$(FILL_DEVEL) "$(ROOT)/data/netglance.desktop.in" > "$(DEVEL_DESKTOP)"
	install -Dm644 "$(ROOT)/data/icons/$(RELEASE_ID).Devel.svg" "$(DEVEL_ICON)"
	install -d "$(dir $(DEVEL_METAINFO))"
	$(FILL_DEVEL) "$(ROOT)/data/netglance.metainfo.xml.in" > "$(DEVEL_METAINFO)"
	install -Dm644 "$(ROOT)/data/icons/$(RELEASE_ID)-symbolic.svg" "$(DEVEL_ICON_SYM)"
	@$(TOUCH_ICONS) "$(DATA_HOME)/icons/hicolor"
	$(FILL_DEVEL) "$(ROOT)/data/netglance.gschema.xml.in" > "$(DEVEL_SCHEMA)"
	$(FILL_DEVEL) "$(ROOT)/data/netglance-recorder.service.in" > "$(DEVEL_UNIT_FILE)"
	$(FILL_DEVEL) "$(ROOT)/data/netglance-recorder.dbus-service.in" > "$(DEVEL_BUS_SERVICE)"
	$(FILL_DEVEL) "$(ROOT)/data/netglance.dbus-service.in" > "$(DEVEL_APP_SERVICE)"
	rm -rf "$(DEVEL_EXT)" && install -d "$(DEVEL_EXT)"
	install -m 644 "$(DEVEL_EXT_BUILD)"/* "$(DEVEL_EXT)/"
	desktop-file-validate "$(DEVEL_DESKTOP)"
	glib-compile-schemas --strict --dry-run "$(SCHEMA_DIR)"
	glib-compile-schemas --strict "$(SCHEMA_DIR)"
	systemd-analyze --user verify "$(DEVEL_UNIT_FILE)"
	@$(RELOAD_SYSTEMD)
	@$(RELOAD_BUS)

# Removes exactly the files dev-install created. The compiled schema cache is
# rebuilt, or removed when no other schema is left; folders are removed only
# when they are left empty.
dev-uninstall:
	-@systemctl --user stop "$(DEVEL_UNIT)" 2>/dev/null
	rm -f "$(DEVEL_DESKTOP)" "$(DEVEL_SCHEMA)" "$(DEVEL_UNIT_FILE)" "$(DEVEL_BUS_SERVICE)" "$(DEVEL_APP_SERVICE)" \
		"$(DEVEL_ICON)" "$(DEVEL_ICON_SYM)" "$(DEVEL_METAINFO)"
	rm -rf "$(DEVEL_EXT)"
	@if [ -d "$(SCHEMA_DIR)" ]; then \
	  if ls "$(SCHEMA_DIR)"/*.gschema.xml >/dev/null 2>&1; then \
	    glib-compile-schemas "$(SCHEMA_DIR)"; \
	  else \
	    rm -f "$(SCHEMA_DIR)/gschemas.compiled"; \
	  fi; \
	fi
	-@rmdir "$(DATA_HOME)/systemd/user" "$(DATA_HOME)/systemd" 2>/dev/null
	@$(RELOAD_SYSTEMD)
	@$(RELOAD_BUS)

# The daily build: release application ID, installed under PREFIX. Each
# build has its own names, settings and history; the development build uses
# the .Devel ID and runs from target/debug (dev-install).
PREFIX       ?= $(HOME)/.local
DESTDIR      ?=
D            := $(DESTDIR)
RELEASE_ID   := io.github.bhagyajitjagdev.Netglance
RELEASE_PATH := /io/github/bhagyajitjagdev/Netglance/
RELEASE_UUID := netglance@bhagyajitjagdev.github.io
BINDIR       := $(PREFIX)/bin
LIBEXECDIR   := $(PREFIX)/libexec
DATADIR      := $(PREFIX)/share
USERUNITDIR  ?= $(DATADIR)/systemd/user
REL_RECORDER := $(LIBEXECDIR)/netglance-recorder
REL_APP      := $(BINDIR)/netglance
REL_DESKTOP  := $(DATADIR)/applications/$(RELEASE_ID).desktop
REL_ICON     := $(DATADIR)/icons/hicolor/scalable/apps/$(RELEASE_ID).svg
REL_METAINFO := $(DATADIR)/metainfo/$(RELEASE_ID).metainfo.xml
REL_ICON_SYM := $(DATADIR)/icons/hicolor/symbolic/apps/$(RELEASE_ID)-symbolic.svg
REL_APP_SERVICE := $(DATADIR)/dbus-1/services/$(RELEASE_ID).service
REL_UNIT     := netglance-recorder.service
REL_UNIT_FILE   := $(USERUNITDIR)/$(REL_UNIT)
REL_BUS_SERVICE := $(DATADIR)/dbus-1/services/$(RELEASE_ID).Recorder.service
REL_SCHEMA_DIR  := $(DATADIR)/glib-2.0/schemas
REL_SCHEMA      := $(REL_SCHEMA_DIR)/$(RELEASE_ID).gschema.xml
REL_EXT         := $(DATADIR)/gnome-shell/extensions/$(RELEASE_UUID)
REL_EXT_BUILD   := $(ROOT)/target/extension/$(RELEASE_UUID)

FILL_RELEASE = sed -e 's|@APP_ID@|$(RELEASE_ID)|g' -e 's|@NAME@|Netglance|g' \
	-e 's|@BINARY@|$(BINDIR)/netglance|g' -e 's|@RECORDER@|$(REL_RECORDER)|g' \
	-e 's|@BUS_NAME@|$(RELEASE_ID).Recorder|g' -e 's|@UNIT@|$(REL_UNIT)|g' \
	-e 's|@SCHEMA_PATH@|$(RELEASE_PATH)|g' -e 's|@UUID@|$(RELEASE_UUID)|g' \
	-e 's|@VERSION@|$(VERSION)|g'

# The package's sources in target/dist/: the committed tree, and the crates
# it builds with, vendored so a package builds offline (Copr's srpm step
# makes the same two files). cargo vendor removes crates no longer used.
dist:
	install -d "$(ROOT)/target/dist"
	cd "$(ROOT)" && git archive --format=tar.gz --prefix=netglance-$(VERSION)/ \
		-o "target/dist/netglance-$(VERSION).tar.gz" HEAD
	cd "$(ROOT)" && cargo vendor --locked --versioned-dirs "target/dist/vendor" >/dev/null
	tar -C "$(ROOT)/target/dist" -cJf "$(ROOT)/target/dist/netglance-$(VERSION)-vendor.tar.xz" vendor
	@ls -l "$(ROOT)/target/dist"/*.tar.*

# The release extension packed, for a manual install or extensions.gnome.org.
ext-zip: extension-release
	gnome-extensions pack --force --out-dir "$(ROOT)/target/extension" "$(REL_EXT_BUILD)" \
		--extra-source=card.js --extra-source=client.js --extra-source=indicator.js \
		--extra-source=constants.js --extra-source=dbus.js
	@ls -l "$(ROOT)/target/extension/$(RELEASE_UUID).shell-extension.zip"

# Installs into target/destdir as a package does (PREFIX=/usr, Fedora's user
# unit folder) and compares the files with tools/install-files.txt. The
# folder is reused: a file left there by an older install shows up in the
# comparison; delete the folder then.
install-check:
	cd "$(ROOT)" && NETGLANCE_PROFILE=release cargo build -q --release -p netglance-recorder -p netglance
	$(MAKE) -s -C "$(ROOT)" install-data DESTDIR="$(ROOT)/target/destdir" PREFIX=/usr \
		USERUNITDIR=/usr/lib/systemd/user
	cd "$(ROOT)/target/destdir" && find . \( -type f -o -type l \) | sed 's|^\.||' | LC_ALL=C sort \
		> "$(ROOT)/target/install-files.txt"
	diff -u "$(ROOT)/tools/install-files.txt" "$(ROOT)/target/install-files.txt"
	@echo "install-check: $$(wc -l < "$(ROOT)/target/install-files.txt") files, as expected"

# Installs the daily build under PREFIX and enables and (re)starts its
# recorder, so a new build takes over at once. GNOME Shell picks up a new or
# changed extension only after the next log out and in.
install:
	cd "$(ROOT)" && NETGLANCE_PROFILE=release cargo build --release -p netglance-recorder -p netglance
	$(MAKE) -C "$(ROOT)" install-data
	@$(TOUCH_ICONS) "$(DATADIR)/icons/hicolor"
	glib-compile-schemas --strict "$(REL_SCHEMA_DIR)"
	systemd-analyze --user verify "$(REL_UNIT_FILE)"
	@$(RELOAD_SYSTEMD)
	@$(RELOAD_BUS)
	systemctl --user enable "$(REL_UNIT)"
	systemctl --user restart "$(REL_UNIT)"
	@echo "Installed. A new or changed extension shows after the next log out and in;"
	@echo "then: gnome-extensions enable $(RELEASE_UUID)"

# Copies an already built release recorder and its data files into
# $(DESTDIR)$(PREFIX) and checks them: no build and no session steps, so
# packages use it too.
install-data: extension-release
	install -Dm755 "$(ROOT)/target/release/netglance-recorder" "$(D)$(REL_RECORDER)"
	install -Dm755 "$(ROOT)/target/release/netglance" "$(D)$(REL_APP)"
	install -d "$(dir $(D)$(REL_UNIT_FILE))" "$(dir $(D)$(REL_BUS_SERVICE))" "$(D)$(REL_SCHEMA_DIR)" \
		"$(dir $(D)$(REL_DESKTOP))"
	$(FILL_RELEASE) "$(ROOT)/data/netglance.desktop.in" > "$(D)$(REL_DESKTOP)"
	install -Dm644 "$(ROOT)/data/icons/$(RELEASE_ID).svg" "$(D)$(REL_ICON)"
	install -d "$(dir $(D)$(REL_METAINFO))"
	$(FILL_RELEASE) "$(ROOT)/data/netglance.metainfo.xml.in" > "$(D)$(REL_METAINFO)"
	install -Dm644 "$(ROOT)/data/icons/$(RELEASE_ID)-symbolic.svg" "$(D)$(REL_ICON_SYM)"
	$(FILL_RELEASE) "$(ROOT)/data/netglance.dbus-service.in" > "$(D)$(REL_APP_SERVICE)"
	$(FILL_RELEASE) "$(ROOT)/data/netglance-recorder.service.in" > "$(D)$(REL_UNIT_FILE)"
	$(FILL_RELEASE) "$(ROOT)/data/netglance-recorder.dbus-service.in" > "$(D)$(REL_BUS_SERVICE)"
	$(FILL_RELEASE) "$(ROOT)/data/netglance.gschema.xml.in" > "$(D)$(REL_SCHEMA)"
	rm -rf "$(D)$(REL_EXT)" && install -d "$(D)$(REL_EXT)"
	install -m 644 "$(REL_EXT_BUILD)"/* "$(D)$(REL_EXT)/"
	glib-compile-schemas --strict --dry-run "$(D)$(REL_SCHEMA_DIR)"
	desktop-file-validate "$(D)$(REL_DESKTOP)"
	appstreamcli validate --no-net --explain "$(D)$(REL_METAINFO)"

# Removes everything install created. The history in ~/.local/share/netglance/
# is kept.
uninstall:
	-systemctl --user disable --now "$(REL_UNIT)" 2>/dev/null
	rm -f "$(REL_RECORDER)" "$(REL_UNIT_FILE)" "$(REL_BUS_SERVICE)" "$(REL_SCHEMA)" \
		"$(REL_APP)" "$(REL_DESKTOP)" "$(REL_APP_SERVICE)" "$(REL_ICON)" "$(REL_ICON_SYM)" \
		"$(REL_METAINFO)"
	rm -rf "$(REL_EXT)"
	@if [ -d "$(REL_SCHEMA_DIR)" ]; then \
	  if ls "$(REL_SCHEMA_DIR)"/*.gschema.xml >/dev/null 2>&1; then \
	    glib-compile-schemas "$(REL_SCHEMA_DIR)"; \
	  else \
	    rm -f "$(REL_SCHEMA_DIR)/gschemas.compiled"; \
	  fi; \
	fi
	@$(RELOAD_SYSTEMD)
	@$(RELOAD_BUS)
