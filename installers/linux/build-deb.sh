#!/bin/sh
set -eu

# Builds Baton-Linux-<arch>.deb. The package installs the CLI and wrapper and
# registers system-wide native messaging manifests for Chrome, Chrome for
# Testing, and Chromium. When the package is installed with sudo it also
# registers user-level manifests for the invoking user's installed Chromium
# browsers, respecting the user's XDG_CONFIG_HOME when it can be read.

TARGET=""
BATON_BIN=""
EXTENSION_ID=""
VERSION=""
OUTPUT=""

usage() {
  cat <<'USAGE'
Usage: build-deb.sh --target <linux-target> --baton-bin <path>
                    --extension-id <id> --version <version> [--output <path>]
USAGE
}

fail() {
  echo "error: $*" >&2
  exit 1
}

while [ $# -gt 0 ]; do
  case "$1" in
    --target) TARGET="${2:-}"; shift 2 ;;
    --baton-bin) BATON_BIN="${2:-}"; shift 2 ;;
    --extension-id) EXTENSION_ID="${2:-}"; shift 2 ;;
    --version) VERSION="${2:-}"; shift 2 ;;
    --output) OUTPUT="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[ -n "$TARGET" ] || fail "--target is required"
[ -n "$BATON_BIN" ] || fail "--baton-bin is required"
[ -n "$VERSION" ] || fail "--version is required"
[ -n "$EXTENSION_ID" ] || fail "--extension-id is required"
[ -f "$BATON_BIN" ] || fail "baton binary not found: $BATON_BIN"
command -v dpkg-deb >/dev/null 2>&1 || fail "dpkg-deb is required"

case "$TARGET" in
  x86_64-unknown-linux-gnu) ARCH=amd64; LABEL=x64 ;;
  aarch64-unknown-linux-gnu) ARCH=arm64; LABEL=arm64 ;;
  *) fail "unsupported Linux target: $TARGET" ;;
esac

case "$EXTENSION_ID" in
  *[!a-p]*|"") fail "extension id must be 32 letters a-p" ;;
esac
[ "${#EXTENSION_ID}" -eq 32 ] || fail "extension id must be 32 letters a-p"

VERSION="${VERSION#v}"
OUTPUT="${OUTPUT:-Baton-Linux-$LABEL.deb}"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/baton-deb.XXXXXX")
trap 'rm -rf "$tmp"' 0 1 2 15

stage="$tmp/root"
mkdir -p "$stage/DEBIAN" "$stage/usr/bin" "$stage/usr/lib/baton" "$stage/usr/share/doc/baton-helper"

install -m 755 "$BATON_BIN" "$stage/usr/bin/baton"

cat > "$stage/usr/lib/baton/baton-native-host" <<'WRAPPER'
#!/bin/sh
set -eu
if [ -z "${BATON_HOME:-}" ]; then
  BATON_HOME="$HOME/.baton"
fi
if [ -z "${PATH:-}" ]; then
  PATH="/usr/local/bin:/usr/bin:/bin"
fi
export BATON_HOME PATH
exec /usr/bin/baton native-host "$@"
WRAPPER
chmod 755 "$stage/usr/lib/baton/baton-native-host"

cat > "$stage/DEBIAN/control" <<CONTROL
Package: baton-helper
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: Baton <baton@users.noreply.github.com>
Homepage: https://github.com/billy-enrizky/baton
Description: Baton Helper for the Baton Chrome extension
 Installs the Baton CLI and the Chrome native messaging host that lets the
 Baton extension run coding harnesses locally.
CONTROL

cat > "$tmp/postinst.template" <<'POSTINSTALL'
#!/bin/sh
set -e

EXTENSION_ID="__EXTENSION_ID__"
WRAPPER="/usr/lib/baton/baton-native-host"

manifest() {
  cat <<MANIFEST
{
  "name": "com.baton.host",
  "description": "Baton native messaging host",
  "path": "$WRAPPER",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$EXTENSION_ID/"]
}
MANIFEST
}

for dir in \
  /etc/opt/chrome/native-messaging-hosts \
  /etc/opt/chrome_for_testing/native-messaging-hosts \
  /etc/chromium/native-messaging-hosts; do
  mkdir -p "$dir"
  manifest > "$dir/com.baton.host.json"
  chmod 644 "$dir/com.baton.host.json"
done

if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
  home=$(getent passwd "$SUDO_USER" 2>/dev/null | cut -d: -f6 || true)
  if [ -n "$home" ] && [ -d "$home" ]; then
    config_home=$(runuser -u "$SUDO_USER" -- sh -c 'printf %s "${XDG_CONFIG_HOME:-}"' 2>/dev/null || true)
    [ -n "$config_home" ] || config_home="$home/.config"
    for rel in \
      google-chrome \
      google-chrome-for-testing \
      chromium \
      BraveSoftware/Brave-Browser \
      microsoft-edge \
      vivaldi \
      Arc; do
      [ -d "$config_home/$rel" ] || continue
      dir="$config_home/$rel/NativeMessagingHosts"
      mkdir -p "$dir"
      manifest > "$dir/com.baton.host.json"
      chmod 644 "$dir/com.baton.host.json"
      chown -R "$SUDO_USER" "$dir" 2>/dev/null || true
    done
  fi
fi
POSTINSTALL
sed "s|__EXTENSION_ID__|$EXTENSION_ID|g" "$tmp/postinst.template" > "$stage/DEBIAN/postinst"
chmod 755 "$stage/DEBIAN/postinst"

cat > "$stage/DEBIAN/postrm" <<'POSTRM'
#!/bin/sh
set -e
case "${1:-remove}" in
  remove|purge)
    for dir in \
      /etc/opt/chrome/native-messaging-hosts \
      /etc/opt/chrome_for_testing/native-messaging-hosts \
      /etc/chromium/native-messaging-hosts; do
      rm -f "$dir/com.baton.host.json"
    done
    if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
      home=$(getent passwd "$SUDO_USER" 2>/dev/null | cut -d: -f6 || true)
      if [ -n "$home" ] && [ -d "$home" ]; then
        config_home=$(runuser -u "$SUDO_USER" -- sh -c 'printf %s "${XDG_CONFIG_HOME:-}"' 2>/dev/null || true)
        [ -n "$config_home" ] || config_home="$home/.config"
        for rel in \
          google-chrome google-chrome-for-testing chromium \
          BraveSoftware/Brave-Browser microsoft-edge vivaldi Arc; do
          rm -f "$config_home/$rel/NativeMessagingHosts/com.baton.host.json"
        done
      fi
    fi
    ;;
esac
POSTRM
chmod 755 "$stage/DEBIAN/postrm"

sh -n "$stage/DEBIAN/postinst"
sh -n "$stage/DEBIAN/postrm"
sh -n "$stage/usr/lib/baton/baton-native-host"

if dpkg-deb --help 2>&1 | grep -q -- --root-owner-group; then
  dpkg-deb --root-owner-group --build "$stage" "$OUTPUT"
else
  dpkg-deb --build "$stage" "$OUTPUT"
fi

echo "built $OUTPUT"
