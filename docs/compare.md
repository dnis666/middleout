# The Pied Piper Project

[Open the browser app](https://dnis666.github.io/middleout/) in a regular Chrome window. Drop a MOV or MP4, or choose it from disk. Select **Compare OFF and ON**. After both exports finish, use each player's controls to play, pause or seek. The download buttons save the same MP4 bytes used by the players. Download both before changing the selection or closing the tab.

The comparison requires WebCodecs with H.264 decoding, WebAssembly and writable origin-private file storage. Leave room on disk for both temporary outputs and both downloads. Either export can exceed the size of an already compressed source. **Ready offline** indicates the app files have been cached. The movie stays on the device.

## Supported input

Use an unfragmented, self-contained MOV or MP4 with one progressive H.264 (avc1) track at exactly 30 fps and optionally one AAC (mp4a) track. The encoder accepts unrotated, square-pixel, limited-range BT.709, 8-bit 4:2:0 video with both dimensions divisible by 16, up to 1280 × 720. Complex edit lists, additional tracks and other formats are unsupported. The parser limits movie metadata to 16 MiB and sample tables to 216,000 video and 512,000 audio entries.

The separate **Compress** action saves a MiddleOut archive of the original file, including its container. Use it for byte-exact restoration or unsupported comparison inputs.

## What the comparison measures

A worker reads the sample tables, feeds a bounded queue of compressed samples to one video decoder and passes each decoded frame to two instances of the same Rust Wasm module. Both call `Encoder::encode_avc` in `src/export.rs` with the same lossless H.264 settings. OFF runs the normal motion search. ON also evaluates the offsets from `Tile::search` in `src/predict.rs`. The page reports the number of additional vectors tried and selected. All selected vectors and residuals use standard H.264 syntax with CAVLC. Both outputs use the same MP4 muxer and copy the original AAC packets. Neither requires the source or a MiddleOut decoder.

The comparisons against the original use the complete selected file and complete MP4 sizes. The saving due to the additional motion search is OFF bytes minus ON bytes, measured relative to OFF. A positive saving between modes can occur even when both files grew.

## Reproduce the browser check

The developer check uses Node.js 22 or later, Chrome and Playwright Core. Point `MIDDLEOUT_DIST` at the exact deployed Pages artifact, including the service worker and Wasm module. The script verifies the assets, drops the local input onto the page, checks progress and both players, verifies the downloads against the previews and audits network requests. Keep the output directories outside the repository and use fresh paths for each run.

```sh
site=https://dnis666.github.io/middleout/
export MIDDLEOUT_DIST="$release/dist"
node scripts/compare-browser.js "$site" "$input" "$results/online"
TEST_OFFLINE=1 node scripts/compare-browser.js "$site" "$input" "$results/offline"
```

Set `CHROME_BIN` if Chrome is outside its usual macOS location. The offline check loads the site once and disables networking before reloading and selecting the movie.
