Name:           bubbledesk
Version:        0.2.0
Release:        1%{?dist}
Summary:        Package Progressive Web Apps as Android apps with Bubblewrap
License:        Apache-2.0
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  make
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
BuildRequires:  pkgconfig(dbus-1)

Requires:       nodejs
Requires:       /usr/bin/npm
Recommends:     android-tools
Recommends:     xdg-utils

# Cargo strips the release binary itself.
%global debug_package %{nil}

%description
A graphical interface for the @bubblewrap/cli tool: create, configure, build and
sign Trusted Web Activity Android projects. Bubblewrap, JDK 17 and the Android
SDK are not bundled.

%prep
%autosetup

%build
cargo build --release --locked

%install
%make_install PREFIX=%{_prefix}

%files
%license LICENSE
%doc README.md
%{_bindir}/bubbledesk
%{_datadir}/applications/org.bubbledesk.BubbleDesk.desktop
%{_datadir}/metainfo/org.bubbledesk.BubbleDesk.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/org.bubbledesk.BubbleDesk.svg
%exclude %{_datadir}/licenses/bubbledesk/LICENSE

%changelog
* Tue Dec 08 2026 BubbleDesk contributors - 0.2.0-1
- Update to 0.2.0

* Sat Dec 05 2026 BubbleDesk contributors - 0.1.0-1
- Initial release
