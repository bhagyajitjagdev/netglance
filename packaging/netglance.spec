# Netglance: RPM for Fedora (Copr). The recorder, the app and their data in
# the main package; the GNOME Shell extension in a noarch subpackage. Crates
# are vendored into Source1, so the build runs offline; `make dist` and
# `.copr/Makefile` make both sources. Task 8.3.

%global app_id   io.github.bhagyajitjagdev.Netglance
%global ext_uuid netglance@bhagyajitjagdev.github.io
%global unit     netglance-recorder.service
# The release profile carries no debug info.
%global debug_package %{nil}

Name:           netglance
Version:        1.0.0
Release:        1%{?dist}
Summary:        Network speed in the GNOME top bar, with a usage history

# Netglance is MIT; the rest are the Rust crates compiled into it, and the
# SQLite library that rusqlite bundles (blessing).
License:        MIT AND (MIT OR Apache-2.0) AND (Unlicense OR MIT) AND (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT) AND Unicode-3.0 AND Zlib AND blessing
URL:            https://github.com/bhagyajitjagdev/netglance
Source0:        %{name}-%{version}.tar.gz
Source1:        %{name}-%{version}-vendor.tar.xz

BuildRequires:  cargo >= 1.92
BuildRequires:  rust >= 1.92
BuildRequires:  gcc
BuildRequires:  make
BuildRequires:  python3
BuildRequires:  pkgconfig(gtk4) >= 4.20
BuildRequires:  pkgconfig(libadwaita-1) >= 1.9
BuildRequires:  pkgconfig(glib-2.0)
BuildRequires:  /usr/bin/glib-compile-schemas
BuildRequires:  desktop-file-utils
BuildRequires:  /usr/bin/appstreamcli
BuildRequires:  systemd-rpm-macros

# Built against these minor versions: automatic dependencies do not carry
# them, and the app does not start on older ones.
Requires:       gtk4%{?_isa} >= 4.20
Requires:       libadwaita%{?_isa} >= 1.9
# Every icon the app shows comes from the Adwaita theme.
Requires:       adwaita-icon-theme
# The speeds in the top bar.
Recommends:     gnome-shell-extension-netglance
%{?systemd_requires}

%description
Netglance shows how fast your network is moving in the GNOME top bar, and
keeps a record of how much you use: today and the last seven days in a card
under the speeds, and a window with the history by day, week, month and
year, for all networks or one device. A small background recorder counts
the bytes; nothing leaves the computer.

%package -n gnome-shell-extension-netglance
Summary:        GNOME Shell extension that shows Netglance's speeds in the top bar
License:        MIT
BuildArch:      noarch
Requires:       gnome-shell >= 50
Requires:       %{name} = %{version}-%{release}

%description -n gnome-shell-extension-netglance
Shows the download and upload speed that the Netglance recorder reports in
the GNOME top bar, with a card for today and the last seven days. It holds
no logic of its own and talks only to the recorder, over D-Bus.

%prep
%autosetup -a 1
mkdir -p .cargo
cat > .cargo/config.toml <<'CONFIG'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
CONFIG

%build
export NETGLANCE_PROFILE=release
cargo build --release --offline --locked -p netglance-recorder -p netglance

%install
make install-data DESTDIR=%{buildroot} PREFIX=%{_prefix} USERUNITDIR=%{_userunitdir}
# Recording starts at the next login, for every user.
install -d %{buildroot}%{_userpresetdir}
echo "enable %{unit}" > %{buildroot}%{_userpresetdir}/80-netglance.preset

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstreamcli validate --no-net %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml
# Unit tests only: the integration tests need a private bus and user
# namespaces, which a build chroot may not give; CI runs them.
cargo test --offline --locked --workspace --lib --bins

%post
%systemd_user_post %{unit}

%preun
%systemd_user_preun %{unit}

%postun
%systemd_user_postun_with_restart %{unit}

%files
%license LICENSE
%doc README.md
%{_bindir}/netglance
%{_libexecdir}/netglance-recorder
%{_userunitdir}/%{unit}
%{_userpresetdir}/80-netglance.preset
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/dbus-1/services/%{app_id}.service
%{_datadir}/dbus-1/services/%{app_id}.Recorder.service
%{_datadir}/glib-2.0/schemas/%{app_id}.gschema.xml
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg
%{_metainfodir}/%{app_id}.metainfo.xml

%files -n gnome-shell-extension-netglance
%license LICENSE
%{_datadir}/gnome-shell/extensions/%{ext_uuid}/

%changelog
* Wed Dec 16 2026 Bhagyajit Jagdev - 1.0.0-1
- First release: speeds in the GNOME top bar, a card with today and the
  last seven days, a history window by day, week, month and year,
  preferences and export.
