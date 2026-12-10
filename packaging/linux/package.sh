#!/bin/sh
# Packs a release build into:
#   - dist/DiscordPhoenix-<version>-linux-x86_64.tar.gz (+ .sha256)
#   - dist/discord-phoenix_<version>_amd64.deb         (+ .sha256, when dpkg-deb is available)
#   - dist/discord-phoenix-<version>-1.x86_64.rpm      (+ .sha256, when rpmbuild is available)
# Run from the repository root after:
#   cargo build --release -p rustcord --bin discord-phoenix
set -eu

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
bin=${1:-target/release/discord-phoenix}
if [ ! -f "$bin" ]; then
    echo "error: binary not found at $bin" >&2
    exit 1
fi

mkdir -p dist

# ---------------------------------------------------------------------------
# 1. Portable .tar.gz archive
# ---------------------------------------------------------------------------
tar_name="DiscordPhoenix-$version-linux-x86_64"
tar_stage="dist/$tar_name"
rm -rf "$tar_stage"
mkdir -p "$tar_stage"
install -m 755 "$bin" "$tar_stage/discord-phoenix"
install -m 644 apps/rustcord/assets/icon-256.png "$tar_stage/discord-phoenix.png"
install -m 644 packaging/linux/rustcord.desktop "$tar_stage/discord-phoenix.desktop"
install -m 755 packaging/linux/install.sh "$tar_stage/install.sh"
install -m 644 LICENSE "$tar_stage/LICENSE"
install -m 644 THIRD_PARTY_NOTICES.md "$tar_stage/THIRD_PARTY_NOTICES.md"

tar -C dist -czf "dist/$tar_name.tar.gz" "$tar_name"
(cd dist && sha256sum "$tar_name.tar.gz" > "$tar_name.tar.gz.sha256")
rm -rf "$tar_stage"
echo "dist/$tar_name.tar.gz"

# ---------------------------------------------------------------------------
# 2. Debian / Ubuntu .deb package
# ---------------------------------------------------------------------------
if command -v dpkg-deb >/dev/null 2>&1; then
    deb_name="discord-phoenix_${version}_amd64.deb"
    deb_stage="dist/deb-stage"
    rm -rf "$deb_stage"
    mkdir -p \
        "$deb_stage/DEBIAN" \
        "$deb_stage/usr/bin" \
        "$deb_stage/usr/share/applications" \
        "$deb_stage/usr/share/icons/hicolor/256x256/apps" \
        "$deb_stage/usr/share/doc/discord-phoenix"

    install -m 755 "$bin" "$deb_stage/usr/bin/discord-phoenix"
    install -m 644 packaging/linux/rustcord.desktop "$deb_stage/usr/share/applications/discord-phoenix.desktop"
    install -m 644 apps/rustcord/assets/icon-256.png "$deb_stage/usr/share/icons/hicolor/256x256/apps/discord-phoenix.png"
    install -m 644 LICENSE "$deb_stage/usr/share/doc/discord-phoenix/LICENSE"
    install -m 644 THIRD_PARTY_NOTICES.md "$deb_stage/usr/share/doc/discord-phoenix/THIRD_PARTY_NOTICES.md"

    installed_kb=$(du -sk "$deb_stage/usr" | awk '{print $1}')
    cat > "$deb_stage/DEBIAN/control" <<EOF
Package: discord-phoenix
Version: $version
Section: net
Priority: optional
Architecture: amd64
Installed-Size: $installed_kb
Maintainer: Discord (Phoenix) <https://github.com/henrylokcw/Discord-Phoenix>
Homepage: https://github.com/henrylokcw/Discord-Phoenix
Depends: libc6, libwebkit2gtk-4.1-0, libgtk-3-0 | libgtk-3-0t64, libasound2 | libasound2t64, libdbus-1-3, libssl3 | libssl3t64, libxdo3
Description: Discord (Phoenix) - lightweight native Discord client
 A fast, native Discord desktop client written in Rust with smooth Phoenix
 animations, voice & video, and discord:// app-link integration.
EOF

    cat > "$deb_stage/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q /usr/share/applications || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
    cat > "$deb_stage/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q /usr/share/applications || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
EOF
    chmod 755 "$deb_stage/DEBIAN/postinst" "$deb_stage/DEBIAN/postrm"

    dpkg-deb --root-owner-group --build "$deb_stage" "dist/$deb_name" >/dev/null
    (cd dist && sha256sum "$deb_name" > "$deb_name.sha256")
    rm -rf "$deb_stage"
    echo "dist/$deb_name"
fi

# ---------------------------------------------------------------------------
# 3. Fedora / RHEL / openSUSE .rpm package
# ---------------------------------------------------------------------------
if command -v rpmbuild >/dev/null 2>&1; then
    rpm_name="discord-phoenix-${version}-1.x86_64.rpm"
    rpm_top="$(pwd)/dist/rpmbuild"
    rm -rf "$rpm_top"
    mkdir -p "$rpm_top/BUILD" "$rpm_top/RPMS" "$rpm_top/SOURCES" "$rpm_top/SPECS" "$rpm_top/SRPMS"

    cp "$bin" "$rpm_top/SOURCES/discord-phoenix"
    cp packaging/linux/rustcord.desktop "$rpm_top/SOURCES/discord-phoenix.desktop"
    cp apps/rustcord/assets/icon-256.png "$rpm_top/SOURCES/discord-phoenix.png"
    cp LICENSE "$rpm_top/SOURCES/LICENSE"
    cp THIRD_PARTY_NOTICES.md "$rpm_top/SOURCES/THIRD_PARTY_NOTICES.md"

    cat > "$rpm_top/SPECS/discord-phoenix.spec" <<EOF
%define debug_package %{nil}
%define _build_id_links none
%define __os_install_post %{nil}

Name:           discord-phoenix
Version:        $version
Release:        1
Summary:        Discord (Phoenix) - lightweight native Discord client
License:        PolyForm-Noncommercial-1.0.0
URL:            https://github.com/henrylokcw/Discord-Phoenix
AutoReqProv:    no
Requires:       libgtk-3.so.0()(64bit)
Requires:       libasound.so.2()(64bit)
Requires:       libdbus-1.so.3()(64bit)
Requires:       libwebkit2gtk-4.1.so.0()(64bit)
Requires:       libxdo.so.3()(64bit)

%description
A fast, native Discord desktop client written in Rust with smooth Phoenix
animations, voice & video, and discord:// app-link integration.

%install
install -Dm755 %{_sourcedir}/discord-phoenix %{buildroot}/usr/bin/discord-phoenix
install -Dm644 %{_sourcedir}/discord-phoenix.desktop %{buildroot}/usr/share/applications/discord-phoenix.desktop
install -Dm644 %{_sourcedir}/discord-phoenix.png %{buildroot}/usr/share/icons/hicolor/256x256/apps/discord-phoenix.png
install -Dm644 %{_sourcedir}/LICENSE %{buildroot}/usr/share/doc/discord-phoenix/LICENSE
install -Dm644 %{_sourcedir}/THIRD_PARTY_NOTICES.md %{buildroot}/usr/share/doc/discord-phoenix/THIRD_PARTY_NOTICES.md

%post
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q /usr/share/applications || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true

%postun
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q /usr/share/applications || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true

%files
/usr/bin/discord-phoenix
/usr/share/applications/discord-phoenix.desktop
/usr/share/icons/hicolor/256x256/apps/discord-phoenix.png
/usr/share/doc/discord-phoenix/LICENSE
/usr/share/doc/discord-phoenix/THIRD_PARTY_NOTICES.md
EOF

    rpmbuild -bb --target x86_64 --define "_topdir $rpm_top" "$rpm_top/SPECS/discord-phoenix.spec" >/dev/null
    cp "$rpm_top/RPMS/x86_64/$rpm_name" "dist/$rpm_name"
    (cd dist && sha256sum "$rpm_name" > "$rpm_name.sha256")
    rm -rf "$rpm_top"
    echo "dist/$rpm_name"
fi
