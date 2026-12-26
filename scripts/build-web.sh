#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
cargo build --locked --release --lib --target wasm32-unknown-unknown
site=${MIDDLEOUT_DIST:-dist}
mkdir -p "$site"
assets="index.html style.css app.js middleout.js middleout.d.ts worker.js movie.js compare.js favicon.svg logo.png manifest.webmanifest"
for asset in $assets; do cp "web/$asset" "$site/"; done
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/middleout.wasm" "$site/"
touch "$site/.nojekyll"
digest=$({ for asset in $assets middleout.wasm; do cat "$site/$asset"; done; cat web/sw.js; } | shasum -a 256 | cut -d' ' -f1)
sed "s/ASSET_DIGEST/$digest/" web/sw.js > "$site/sw.js"
for asset in $assets middleout.wasm sw.js; do
  if LC_ALL=C grep -aFq "$HOME/" "$site/$asset"; then
    echo "Local home path found in $asset" >&2
    exit 1
  fi
done
echo "Static site in $site, assets $digest"
