#!/bin/sh
set -eu

# Builds Baton-macOS-<arch>.pkg. The package is unsigned because Baton has no
# Apple Developer ID certificate; Gatekeeper asks the user to allow the
# installer on first run. The postinstall step copies the helper into the
# signed-in user's ~/.local/bin so silent updates can replace it, writes the
# user-level native messaging manifests for every installed Chromium browser,
# and falls back to the system-wide Chrome and Chromium directories when no
# user home can be resolved.

TARGET=""
BATON_BIN=""
EXTENSION_ID=""
VERSION=""
OUTPUT=""

usage() {
  cat <<'USAGE'
Usage: build-pkg.sh --target <macos-target> --baton-bin <path>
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
command -v pkgbuild >/dev/null 2>&1 || fail "pkgbuild is required on macOS"

case "$TARGET" in
  aarch64-apple-darwin) LABEL=arm64 ;;
  x86_64-apple-darwin) LABEL=x64 ;;
  *) fail "unsupported macOS target: $TARGET" ;;
esac

case "$EXTENSION_ID" in
  *[!a-p]*|"") fail "extension id must be 32 letters a-p" ;;
esac
[ "${#EXTENSION_ID}" -eq 32 ] || fail "extension id must be 32 letters a-p"

VERSION="${VERSION#v}"
OUTPUT="${OUTPUT:-Baton-macOS-$LABEL.pkg}"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/baton-pkg.XXXXXX")
trap 'rm -rf "$tmp"' 0 1 2 15

root="$tmp/root"
scripts="$tmp/scripts"
mkdir -p "$root/usr/local/libexec/baton" "$scripts"
install -m 755 "$BATON_BIN" "$root/usr/local/libexec/baton/baton"

cat > "$scripts/postinstall" <<POSTINSTALL
#!/bin/sh
set -eu
EXTENSION_ID='$EXTENSION_ID'
SEED='/usr/local/libexec/baton/baton'

TARGET_USER="\$(stat -f%Su /dev/console 2>/dev/null || true)"
case "\$TARGET_USER" in
  ''|root|loginwindow) TARGET_USER="\${SUDO_USER:-}" ;;
esac
TARGET_HOME=""
if [ -n "\$TARGET_USER" ]; then
  TARGET_HOME="\$(dscl . -read "/Users/\$TARGET_USER" NFSHomeDirectory 2>/dev/null | awk '{print \$2}')"
fi

quote() {
  printf "'%s'" "\$(printf '%s' "\$1" | sed "s/'/'\\\\\\\\''/g")"
}

write_manifest() {
  dir=\$1
  wrapper=\$2
  mkdir -p "\$dir"
  cat > "\$dir/com.baton.host.json" <<MANIFEST
{
  "name": "com.baton.host",
  "description": "Baton native messaging host",
  "path": "\$wrapper",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://\$EXTENSION_ID/"]
}
MANIFEST
  chmod 644 "\$dir/com.baton.host.json"
  if [ -n "\$TARGET_USER" ]; then
    chown "\$TARGET_USER" "\$dir/com.baton.host.json" 2>/dev/null || true
  fi
}

if [ -n "\$TARGET_HOME" ] && [ -d "\$TARGET_HOME" ]; then
  mkdir -p "\$TARGET_HOME/.local/bin" "\$TARGET_HOME/.baton/native-host"
  chmod 700 "\$TARGET_HOME/.baton" "\$TARGET_HOME/.baton/native-host" 2>/dev/null || true
  cp "\$SEED" "\$TARGET_HOME/.local/bin/baton"
  chmod 755 "\$TARGET_HOME/.local/bin/baton"
  if [ ! -e "\$TARGET_HOME/.baton/secrets.env" ]; then
    : > "\$TARGET_HOME/.baton/secrets.env"
    chmod 600 "\$TARGET_HOME/.baton/secrets.env"
  fi
  chown "\$TARGET_USER" "\$TARGET_HOME/.local" "\$TARGET_HOME/.local/bin" "\$TARGET_HOME/.local/bin/baton" "\$TARGET_HOME/.baton" "\$TARGET_HOME/.baton/native-host" 2>/dev/null || true
  [ ! -e "\$TARGET_HOME/.baton/secrets.env" ] || chown "\$TARGET_USER" "\$TARGET_HOME/.baton/secrets.env" 2>/dev/null || true

  WRAPPER="\$TARGET_HOME/.baton/native-host/baton-native-host"
  {
    printf '#!/bin/sh\n'
    printf 'BATON_HOME=%s\n' "\$(quote "\$TARGET_HOME/.baton")"
    printf 'PATH=%s\n' "\$(quote "\$TARGET_HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")"
    printf 'export BATON_HOME PATH\n'
    printf 'exec %s native-host "\$@"\n' "\$(quote "\$TARGET_HOME/.local/bin/baton")"
  } > "\$WRAPPER"
  chmod 755 "\$WRAPPER"
  chown "\$TARGET_USER" "\$WRAPPER" 2>/dev/null || true

  for support in \\
    "Google/Chrome" \\
    "Google/ChromeForTesting" \\
    "Chromium" \\
    "BraveSoftware/Brave-Browser" \\
    "Microsoft Edge" \\
    "Arc" \\
    "Vivaldi"; do
    app_dir="\$TARGET_HOME/Library/Application Support/\$support"
    [ -d "\$app_dir" ] || continue
    write_manifest "\$app_dir/NativeMessagingHosts" "\$WRAPPER"
  done
  exit 0
fi

# No signed-in user was found (for example a managed unattended install):
# register system-wide manifests for Chrome, Chrome for Testing, and Chromium.
WRAPPER='/usr/local/libexec/baton/baton-native-host'
{
  printf '#!/bin/sh\n'
  printf 'if [ -z "\${BATON_HOME:-}" ]; then\n'
  printf '  BATON_HOME="\$HOME/.baton"\n'
  printf 'fi\n'
  printf 'export BATON_HOME\n'
  printf "exec '%s' native-host \"\$@\"\n" "\$SEED"
} > "\$WRAPPER"
chmod 755 "\$WRAPPER"
for dir in \\
  "/Library/Google/Chrome/NativeMessagingHosts" \\
  "/Library/Google/ChromeForTesting/NativeMessagingHosts" \\
  "/Library/Application Support/Chromium/NativeMessagingHosts"; do
  write_manifest "\$dir" "\$WRAPPER"
done
POSTINSTALL
chmod 755 "$scripts/postinstall"

sh -n "$scripts/postinstall"

pkgbuild \
  --root "$root" \
  --scripts "$scripts" \
  --identifier "com.baton.helper" \
  --version "$VERSION" \
  --install-location "/" \
  "$OUTPUT"

echo "built $OUTPUT"
