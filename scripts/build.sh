#!/usr/bin/env bash
# Builds Dictate, refreshes dist/, and creates a new-version portable tarball and
# .deb in releases/. With --install, also installs the .deb (sudo) and starts
# Dictate. Never uploads anywhere.
set -euo pipefail
umask 022

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
offline=()
install=0
for argument in "$@"; do
    case "$argument" in
        --offline) offline=(--offline) ;;
        --install) install=1 ;;
        *) echo "Usage: $0 [--offline] [--install]" >&2; exit 2 ;;
    esac
done

next_version() {
    local state="$1" package="$2" major minor patch previous
    IFS=. read -r major minor patch <<<"$package"
    patch=$((patch + 1))
    if [[ -f "$state" ]]; then
        previous="$(tr -d '[:space:]' <"$state")"
        IFS=. read -r pmajor pminor ppatch <<<"$previous"
        if [[ "$pmajor" == "$major" && "$pminor" == "$minor" ]] && ((ppatch + 1 > patch)); then
            patch=$((ppatch + 1))
        fi
    fi
    if ((patch > 65535)); then
        echo 'Build version exhausted; increase the package minor version.' >&2
        return 1
    fi
    echo "$major.$minor.$patch" >"$state"
    echo "$major.$minor.$patch"
}

stop_dictate() {
    # Quit through the app first so playback mute is restored and downloads stop.
    if pgrep -x dictate >/dev/null; then
        echo 'Stopping Dictate...'
        gdbus call --session --dest io.github.patrickiel.Dictate \
            --object-path /io/github/patrickiel/Dictate \
            --method io.github.patrickiel.Dictate1.Quit >/dev/null 2>&1 || true
        for _ in $(seq 50); do
            pgrep -x dictate >/dev/null || break
            sleep 0.1
        done
        pkill -x dictate 2>/dev/null || true
    fi
    pkill -x dictate-engine 2>/dev/null || true
}

cargo_build() {
    cargo build --release --locked "${offline[@]}" --manifest-path "$1"
}

# Tests can source the helpers without building.
[[ "${DICTATE_BUILD_HELPERS_ONLY:-}" == 1 ]] && return 0

command -v cargo >/dev/null || [[ ! -f "$HOME/.cargo/env" ]] || source "$HOME/.cargo/env"
command -v cargo >/dev/null || {
    echo 'Rust is missing. Install it with:' >&2
    echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    exit 1
}
command -v cc >/dev/null || { echo 'A C compiler is missing. Install it with: sudo apt install build-essential' >&2; exit 1; }
mkdir -p "$root/target"
exec 9>"$root/target/.build-lock"
flock -n 9 || { echo 'Another Dictate build is running.' >&2; exit 1; }

package_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"
# A release build gets its version from the tag.
version="${DICTATE_BUILD_VERSION:-$(next_version "$root/.build-version" "$package_version")}"
export DICTATE_BUILD_VERSION="$version"
echo "Building Dictate $version..."
cargo_build "$root/Cargo.toml"
cargo_build "$root/engine/Cargo.toml"

stop_dictate
dist="$root/dist"
mkdir -p "$dist"
# Replace by rename so a binary that is still mapped is never overwritten in place.
for pair in "target/release/dictate:dictate" "engine/target/release/dictate-engine:dictate-engine"; do
    install -m 755 "$root/${pair%%:*}" "$dist/.${pair##*:}.new"
    mv -f "$dist/.${pair##*:}.new" "$dist/${pair##*:}"
done
install -m 644 "$root/MODEL-NOTICE.txt" "$dist/MODEL-NOTICE.txt"
install -m 644 "$root/assets/70-dictate.rules" "$dist/70-dictate.rules"
echo "$version" >"$dist/version.txt"
[[ "$("$dist/dictate" --version)" == "Dictate $version" ]] || { echo 'Version mismatch in dist/dictate' >&2; exit 1; }

releases="$root/releases"
mkdir -p "$releases"
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT

# Portable tarball: app executables only; the model downloads on first launch and
# config.json is created beside the executable, so upgrades keep settings.
portable="$staging/dictate-$version"
mkdir -p "$portable"
for file in dictate dictate-engine MODEL-NOTICE.txt version.txt 70-dictate.rules; do
    cp -p "$dist/$file" "$portable/"
done
tarball="$releases/dictate-$version-linux-x86_64.tar.gz"
tar -C "$staging" --owner=0 --group=0 -czf "$tarball" "dictate-$version"

# .deb: installs to /opt (read-only), so data uses ~/.local/share/dictate and
# settings ~/.config/dictate, which upgrades and removal leave untouched.
deb="$staging/deb"
mkdir -p "$deb/DEBIAN" "$deb/opt/dictate" "$deb/usr/bin" "$deb/usr/share/applications" \
    "$deb/usr/share/icons/hicolor/256x256/apps" "$deb/usr/lib/udev/rules.d"
for file in dictate dictate-engine MODEL-NOTICE.txt version.txt; do
    cp -p "$dist/$file" "$deb/opt/dictate/"
done
ln -s /opt/dictate/dictate "$deb/usr/bin/dictate"
install -m 644 "$root/assets/icon.png" "$deb/usr/share/icons/hicolor/256x256/apps/dictate.png"
install -m 644 "$root/assets/70-dictate.rules" "$deb/usr/lib/udev/rules.d/70-dictate.rules"
cat >"$deb/usr/share/applications/dictate.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Dictate
Comment=Local dictation with a hotkey for each language
Exec=/opt/dictate/dictate
Icon=dictate
Terminal=false
Categories=Utility;Accessibility;
EOF
cat >"$deb/DEBIAN/control" <<EOF
Package: dictate
Version: $version
Architecture: amd64
Maintainer: Patrick Demichiel <86125971+patrickiel@users.noreply.github.com>
Depends: libc6, libstdc++6, libxkbcommon0, gnome-shell (>= 46), pipewire-pulse | pulseaudio, udev
Section: utils
Priority: optional
Description: Minimal local dictation for GNOME
 Ctrl+Space dictates English and Left Alt+Space German; more of 25 languages and
 other hotkeys can be set (Nemotron-Labs Unified ASR). Speech stays on this computer; the model
 downloads on first launch.
EOF
cat >"$deb/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = configure ]; then
    modprobe uinput 2>/dev/null || true
    udevadm control --reload-rules 2>/dev/null || true
    udevadm trigger --action=change --subsystem-match=input --subsystem-match=misc 2>/dev/null || true
fi
EOF
cat >"$deb/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
udevadm control --reload-rules 2>/dev/null || true
EOF
chmod 755 "$deb/DEBIAN/postinst" "$deb/DEBIAN/postrm"
package="$releases/dictate_${version}_amd64.deb"
dpkg-deb --root-owner-group --build "$deb" "$package" >/dev/null

echo "Portable: $tarball"
echo "Package:  $package"

if ((install)); then
    echo 'Installing the package (sudo)...'
    # apt's unprivileged _apt user cannot read files in a private home folder.
    apt_copy="$(mktemp -d)"
    trap 'rm -rf "$staging" "$apt_copy"' EXIT
    chmod 755 "$apt_copy"
    install -m 644 "$package" "$apt_copy/"
    sudo apt-get install -y --reinstall "$apt_copy/$(basename "$package")"
    setsid -f /opt/dictate/dictate >/dev/null 2>&1
    echo 'Dictate is running. Its microphone icon is in the top bar.'
fi
