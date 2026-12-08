#!/bin/sh
# Validate the Mintlify source and render the static export that Cloudflare
# Pages serves under /docs. Mintlify hosting itself cannot serve a subpath.
set -eu

root=$(cd -- "$(dirname -- "$0")" && pwd)
cd "$root"

# Pin until mint@latest stops resolving to an unpublished @mintlify/cli.
mint_version=4.3.145
npx -y "mint@$mint_version" validate
npx -y "mint@$mint_version" export --base-path /docs --output "$root/docs-export.zip"

work=$(mktemp -d)
unzip -q "$root/docs-export.zip" -d "$work"
mkdir -p "$root/../site/docs"
rsync -a --delete \
  --exclude 'README.md' \
  --exclude '__pycache__' \
  --exclude 'build.sh' \
  --exclude 'postprocess.py' \
  --exclude 'serve.js' \
  --exclude 'Start Docs.command' \
  --exclude 'Start Docs.bat' \
  "$work/" "$root/../site/docs/"
rm -f "$root/docs-export.zip"
printf 'docs built into %s\n' "$root/../site/docs"

uv run --no-project python "$root/postprocess.py" \
  --docs-root "$root/../site/docs" \
  --site-root "$root/../site" \
  --site-url https://baton.openbrowser.me \
  --base-path /docs
