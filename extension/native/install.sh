#!/bin/sh
set -eu

# Chrome Web Store item id. Fill in after the first store upload, or pass
# --extension-id or BATON_EXTENSION_ID (the unpacked build shows its id on
# the setup screen).
DEFAULT_EXTENSION_ID=""

usage() {
  cat <<'USAGE'
Install the Baton Chrome native messaging host.

Usage: install.sh [--extension-id <id>] [--baton-bin <path>] [--home <dir>]
                  [--install-dir <dir>] [--browser-dir <dir>]... [--open-store]

Options:
  --extension-id  Chrome extension id allowed to launch the host
                  (default: BATON_EXTENSION_ID)
  --baton-bin     Baton executable (default: BATON_BIN or baton on PATH)
  --home          Baton home (default: BATON_HOME or ~/.baton)
  --install-dir   Wrapper directory (default: <home>/native-host)
  --browser-dir   NativeMessagingHosts directory; repeat for each browser
  --open-store    Open the Chrome Web Store listing after installing
USAGE
}

EXTENSION_ID="${BATON_EXTENSION_ID:-$DEFAULT_EXTENSION_ID}"
BATON_BIN="${BATON_BIN:-}"
BATON_HOME_DIR="${BATON_HOME:-$HOME/.baton}"
INSTALL_DIR=""
BROWSER_DIRS=""
EXPLICIT_BROWSER_DIRS=0
OPEN_STORE=0

while [ $# -gt 0 ]; do
  case "$1" in
    --extension-id)
      EXTENSION_ID="${2:-}"
      shift 2
      ;;
    --baton-bin)
      BATON_BIN="${2:-}"
      shift 2
      ;;
    --home)
      BATON_HOME_DIR="${2:-}"
      shift 2
      ;;
    --install-dir)
      INSTALL_DIR="${2:-}"
      shift 2
      ;;
    --browser-dir)
      BROWSER_DIRS="$BROWSER_DIRS
${2:-}"
      EXPLICIT_BROWSER_DIRS=1
      shift 2
      ;;
    --open-store)
      OPEN_STORE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [ -z "$EXTENSION_ID" ]; then
  echo "extension id is required; pass --extension-id <id>" >&2
  usage >&2
  exit 2
fi

if [ -z "$BATON_BIN" ]; then
  BATON_BIN="$(command -v baton || true)"
fi
if [ -z "$BATON_BIN" ] || [ ! -x "$BATON_BIN" ]; then
  echo "baton executable not found; pass --baton-bin" >&2
  exit 1
fi

quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

umask 077
mkdir -p "$BATON_HOME_DIR"
chmod 700 "$BATON_HOME_DIR" 2>/dev/null || true
if [ ! -e "$BATON_HOME_DIR/secrets.env" ]; then
  : > "$BATON_HOME_DIR/secrets.env"
fi
chmod 600 "$BATON_HOME_DIR/secrets.env" 2>/dev/null || true

INSTALL_DIR="${INSTALL_DIR:-$BATON_HOME_DIR/native-host}"
mkdir -p "$INSTALL_DIR"
chmod 700 "$INSTALL_DIR" 2>/dev/null || true
WRAPPER="$INSTALL_DIR/baton-native-host"

# Keep the install-time PATH, plus the common places a harness CLI can live
# when it is installed after Baton.
WRAPPER_PATH="${PATH:-/usr/bin:/bin}"
for extra in "$HOME/.local/bin" "$HOME/.bun/bin" "$HOME/.npm-global/bin" "/opt/homebrew/bin" "/usr/local/bin"; do
  case ":$WRAPPER_PATH:" in
    *":$extra:"*) ;;
    *)
      if [ -d "$extra" ]; then
        WRAPPER_PATH="$extra:$WRAPPER_PATH"
      fi
      ;;
  esac
done

cat > "$WRAPPER" <<WRAPPER_EOF
#!/bin/sh
BATON_HOME=$(quote "$BATON_HOME_DIR")
PATH=$(quote "$WRAPPER_PATH")
export BATON_HOME PATH
WRAPPER_EOF
for name in CLAUDE_CONFIG_DIR CODEX_HOME CURSOR_HOME GROK_HOME GEMINI_HOME XDG_CONFIG_HOME OPENCODE_BIN BATON_OPENCODE_BIN; do
  eval "value=\${$name-}"
  if [ -n "$value" ]; then
    printf '%s=%s\nexport %s\n' "$name" "$(quote "$value")" "$name" >> "$WRAPPER"
  fi
done
printf 'exec %s native-host "$@"\n' "$(quote "$BATON_BIN")" >> "$WRAPPER"
chmod 755 "$WRAPPER"
chmod 600 "$BATON_HOME_DIR/native-host/credentials.json" 2>/dev/null || true
chmod 600 "$BATON_HOME_DIR/native-host/serve.log" 2>/dev/null || true

if [ "$EXPLICIT_BROWSER_DIRS" -eq 0 ]; then
  case "$(uname -s)" in
    Darwin)
      BROWSER_DIRS="$HOME/Library/Application Support/Google/Chrome/NativeMessagingHosts
$HOME/Library/Application Support/Google/ChromeForTesting/NativeMessagingHosts
$HOME/Library/Application Support/Chromium/NativeMessagingHosts
$HOME/Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts
$HOME/Library/Application Support/Microsoft Edge/NativeMessagingHosts
$HOME/Library/Application Support/Arc/NativeMessagingHosts
$HOME/Library/Application Support/Arc/User Data/NativeMessagingHosts
$HOME/Library/Application Support/Vivaldi/NativeMessagingHosts"
      ;;
    Linux)
      CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
      BROWSER_DIRS="$CONFIG_HOME/google-chrome/NativeMessagingHosts
$CONFIG_HOME/google-chrome-for-testing/NativeMessagingHosts
$CONFIG_HOME/chromium/NativeMessagingHosts
$CONFIG_HOME/BraveSoftware/Brave-Browser/NativeMessagingHosts
$CONFIG_HOME/microsoft-edge/NativeMessagingHosts
$CONFIG_HOME/vivaldi/NativeMessagingHosts
$CONFIG_HOME/Arc/NativeMessagingHosts"
      ;;
    *)
      echo "unsupported OS; pass --browser-dir" >&2
      exit 1
      ;;
  esac
fi

OLD_IFS="$IFS"
IFS='
'
for dir in $BROWSER_DIRS; do
  [ -n "$dir" ] || continue
  if [ "$EXPLICIT_BROWSER_DIRS" -eq 0 ]; then
    # Auto-detected directories: only register a browser whose profile
    # directory already exists, so an install does not litter unused homes.
    parent=$(dirname "$dir")
    if [ ! -d "$parent" ]; then
      continue
    fi
  fi
  mkdir -p "$dir"
  cat > "$dir/com.baton.host.json" <<MANIFEST_EOF
{
  "name": "com.baton.host",
  "description": "Baton native messaging host",
  "path": "$WRAPPER",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://$EXTENSION_ID/"]
}
MANIFEST_EOF
  echo "installed $dir/com.baton.host.json"
done
IFS="$OLD_IFS"

STORE_URL="https://chromewebstore.google.com/detail/$EXTENSION_ID"
echo "Chrome Web Store: $STORE_URL"
# BATON_NO_STORE_OPEN=1 prints the URL without launching a browser, so
# automation and tests never open the Chrome Web Store.
if [ "$OPEN_STORE" -eq 1 ] && [ -z "${BATON_NO_STORE_OPEN:-}" ]; then
  if command -v open >/dev/null 2>&1; then
    open "$STORE_URL" >/dev/null 2>&1 || true
  elif command -v xdg-open >/dev/null 2>&1; then
    xdg-open "$STORE_URL" >/dev/null 2>&1 || true
  fi
fi
