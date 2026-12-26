#!/bin/sh
set -eu
D=$1
baseline=$2
legacy=${3:-}
bin=target/release/middleout
original="$D/stereo.rgb"
test -x "$baseline"
test -x "$bin"
test -f "$original"
python3 - "$D/manifest.json" <<'PY'
import json, sys
with open(sys.argv[1]) as f, open('docs/results/kitti.json') as expected:
    if json.load(f) != json.load(expected):
        raise ValueError('This run needs the frozen 2021-pair KITTI manifest')
PY
mkdir -p "$D/player"
if test -n "$legacy"; then
    "$legacy" pack "$original" -o "$D/generic.mo"
    "$legacy" unpack "$D/generic.mo" -o "$D/generic.rgb"
    sh scripts/stereo-verify.sh "$original" "$D/generic.mo" "$D/generic.rgb"
fi
"$baseline" pack "$original" --stereo 1226x370@10 --temporal --cross --fast -o "$D/baseline.mo"
"$baseline" unpack "$D/baseline.mo" -o "$D/baseline.rgb"
sh scripts/stereo-verify.sh "$original" "$D/baseline.mo" "$D/baseline.rgb"
"$bin" trial "$original" --stereo 1226x370@10
archive="$D/player/stereo.mo"
restored="$D/native-restored.rgb"
"$bin" pack "$original" --stereo 1226x370@10 --temporal --cross --fast -o "$archive"
"$bin" unpack "$archive" -o "$restored"
sh scripts/stereo-verify.sh "$original" "$archive" "$restored"
if command -v ffmpeg >/dev/null; then
    sh scripts/ffv1.sh "$D"
fi
