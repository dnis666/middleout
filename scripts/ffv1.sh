#!/bin/sh
set -eu
D=$1
set -- $(python3 - "$D/manifest.json" <<'PY'
import json, sys
m = json.load(open(sys.argv[1]))
print('%d %d %d' % (m['width'], 2*m['height'], m['fps']))
PY
)
ffmpeg -nostdin -n -v warning -f rawvideo -pixel_format rgb24 -video_size "${1}x${2}" -framerate "$3" -i "$D/stereo.rgb" \
  -c:v ffv1 -level 3 -coder 1 -context 1 -threads 4 -pix_fmt bgr0 "$D/ffv1.mkv"
ffmpeg -nostdin -n -v warning -i "$D/ffv1.mkv" -f rawvideo -pix_fmt rgb24 "$D/ffv1.rgb"
sh "$(dirname "$0")/stereo-verify.sh" "$D/stereo.rgb" "$D/ffv1.mkv" "$D/ffv1.rgb"
