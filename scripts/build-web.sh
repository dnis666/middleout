#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo build --locked --release --lib --target wasm32-unknown-unknown
site=${MIDDLEOUT_DIST:-dist}
mkdir -p "$site"
cp web/index.html web/style.css web/app.js web/middleout.js web/middleout.d.ts web/worker.js "$site/"
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/middleout.wasm" "$site/"
touch "$site/.nojekyll"
digest=$(cat "$site"/index.html "$site"/style.css "$site"/app.js "$site"/worker.js "$site"/middleout.js "$site"/middleout.wasm web/sw.js | shasum -a 256 | cut -d' ' -f1)
sed "s/ASSET_DIGEST/$digest/" web/sw.js > "$site/sw.js"
echo "Static site in $site, assets $digest"
