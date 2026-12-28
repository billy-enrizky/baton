#!/bin/sh
set -eu

# One-command Baton Helper install for macOS and Linux.
# Downloads the latest release baton binary, verifies its SHA-256, installs
# it, and registers the Chrome native messaging host for the Baton extension.

REPO="${BATON_REPO:-billy-enrizky/baton}"
RAW_BASE="${BATON_RAW_BASE:-https://raw.githubusercontent.com/${REPO}/main}"
VERSION="${BATON_VERSION:-latest}"
INSTALL_DIR="${BATON_INSTALL_DIR:-$HOME/.local/bin}"
BATON_HOME_DIR="${BATON_HOME:-$HOME/.baton}"
EXTENSION_ID="${BATON_EXTENSION_ID:-}"
BATON_BIN="${BATON_BIN:-}"
OPEN_STORE=0

usage() {
  cat <<'USAGE'
Install Baton and register the Chrome native messaging host.

Usage: install-helper.sh [--extension-id <id>] [--baton-bin <path>]
                         [--home <dir>] [--install-dir <dir>]
                         [--version <tag>] [--open-store]

Options:
  --extension-id  Chrome extension id (default: BATON_EXTENSION_ID or the
                  published id in extension/cws.json)
  --baton-bin     Use an existing baton executable instead of downloading one
  --home          Baton home (default: BATON_HOME or ~/.baton)
  --install-dir   Where to install baton (default: ~/.local/bin)
  --version       Release tag to install (default: latest)
  --open-store    Open the Chrome Web Store listing after installing
USAGE
}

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
    --version)
      VERSION="${2:-}"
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

download() {
  url=$1
  dest=$2
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --retry-delay 1 --connect-timeout 10 --max-time 120 "$url" -o "$dest"
  elif command -v wget >/dev/null 2>&1; then
    wget -q --tries=3 --timeout=30 -O "$dest" "$url"
  else
    echo "curl or wget is required" >&2
    return 1
  fi
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/baton-helper.XXXXXX")
trap 'rm -rf "$tmp"' 0 1 2 15

if [ -z "$BATON_BIN" ]; then
  download "${RAW_BASE}/install.sh" "$tmp/install.sh"
  BATON_VERSION="$VERSION" BATON_INSTALL_DIR="$INSTALL_DIR" sh "$tmp/install.sh"
  BATON_BIN="$INSTALL_DIR/baton"
fi

if [ ! -x "$BATON_BIN" ]; then
  echo "baton executable not found at $BATON_BIN" >&2
  exit 1
fi

if [ -z "$EXTENSION_ID" ]; then
  if download "${RAW_BASE}/extension/cws.json" "$tmp/cws.json" 2>/dev/null; then
    EXTENSION_ID=$(sed -n 's/.*"extensionId"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp/cws.json" | head -n 1)
  fi
fi
if [ -z "$EXTENSION_ID" ]; then
  echo "extension id is required; pass --extension-id <id> (the Baton tab shows it on the helper screen)" >&2
  exit 2
fi

download "${RAW_BASE}/extension/native/install.sh" "$tmp/native-install.sh"
if [ "$OPEN_STORE" -eq 1 ]; then
  sh "$tmp/native-install.sh" --extension-id "$EXTENSION_ID" --baton-bin "$BATON_BIN" --home "$BATON_HOME_DIR" --install-dir "$BATON_HOME_DIR/native-host" --open-store
else
  sh "$tmp/native-install.sh" --extension-id "$EXTENSION_ID" --baton-bin "$BATON_BIN" --home "$BATON_HOME_DIR" --install-dir "$BATON_HOME_DIR/native-host"
fi
