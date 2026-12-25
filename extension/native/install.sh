#!/bin/sh
set -eu

usage() {
  cat <<'USAGE'
Install the Baton Chrome native messaging host.

Usage: install.sh --extension-id <id> [--baton-bin <path>] [--home <dir>]
                  [--install-dir <dir>] [--browser-dir <dir>]...

Options:
  --extension-id  Chrome extension id allowed to launch the host (required)
  --baton-bin     Baton executable (default: BATON_BIN or baton on PATH)
  --home          Baton home (default: BATON_HOME or ~/.baton)
  --install-dir   Wrapper directory (default: <home>/native-host)
  --browser-dir   NativeMessagingHosts directory; repeat for each browser
USAGE
}

EXTENSION_ID=""
BATON_BIN="${BATON_BIN:-}"
BATON_HOME_DIR="${BATON_HOME:-$HOME/.baton}"
INSTALL_DIR=""
BROWSER_DIRS=""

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
      shift 2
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
  echo "--extension-id is required" >&2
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

INSTALL_DIR="${INSTALL_DIR:-$BATON_HOME_DIR/native-host}"
mkdir -p "$INSTALL_DIR"
WRAPPER="$INSTALL_DIR/baton-native-host"
cat > "$WRAPPER" <<WRAPPER_EOF
#!/bin/sh
BATON_HOME=$(quote "$BATON_HOME_DIR")
PATH=$(quote "${PATH:-/usr/bin:/bin}")
export BATON_HOME PATH
WRAPPER_EOF
for name in CLAUDE_CONFIG_DIR CODEX_HOME CURSOR_HOME GROK_HOME GEMINI_HOME XDG_CONFIG_HOME OPENCODE_BIN BATON_OPENCODE_BIN; do
  eval "value=\${$name-}"
  if [ -n "$value" ]; then
    printf '%s=%s\nexport %s\n' "$name" "$(quote "$value")" "$name" >> "$WRAPPER"
  fi
done
printf 'exec %s native-host\n' "$(quote "$BATON_BIN")" >> "$WRAPPER"
chmod 755 "$WRAPPER"

if [ -z "$BROWSER_DIRS" ]; then
  case "$(uname -s)" in
    Darwin)
      BROWSER_DIRS="$HOME/Library/Application Support/Google/Chrome/NativeMessagingHosts
$HOME/Library/Application Support/Google/ChromeForTesting/NativeMessagingHosts
$HOME/Library/Application Support/Chromium/NativeMessagingHosts"
      ;;
    Linux)
      CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
      BROWSER_DIRS="$CONFIG_HOME/google-chrome/NativeMessagingHosts
$CONFIG_HOME/google-chrome-for-testing/NativeMessagingHosts
$CONFIG_HOME/chromium/NativeMessagingHosts"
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
