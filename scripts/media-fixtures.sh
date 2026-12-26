#!/bin/sh
set -eu
D=$1
dir=$2
mkdir "$dir"
: > "$dir/empty"
printf '\000\000\000\030ftypisom' > "$dir/invalid-media"
head -c 1500000 "$D/stereo.rgb" > "$dir/bytes"
ffmpeg -nostdin -v error -f lavfi -i 'anoisesrc=d=8:r=48000:a=0.003:seed=17' -ac 2 -c:a pcm_s16le "$dir/audio.wav"
python3 - "$dir/audio24.wav" <<'PY'
import random
import sys
import wave

rng = random.Random(18)
with wave.open(sys.argv[1], 'wb') as out:
    out.setparams((2, 3, 48000, 0, 'NONE', 'not compressed'))
    for _ in range(8):
        out.writeframesraw(b''.join(rng.randint(-24000, 24000).to_bytes(3, 'little', signed=True)
                                   for _ in range(48000 * 2)))
PY
ffmpeg -nostdin -v error -i "$dir/audio.wav" -c:a libmp3lame -b:a 128k "$dir/audio.mp3"
ffmpeg -nostdin -v error -i "$dir/audio.wav" -ac 1 -c:a pcm_s16le "$dir/mono16.wav"
ffmpeg -nostdin -v error -i "$dir/audio24.wav" -ac 1 -c:a pcm_s24le "$dir/mono24.wav"
ffmpeg -nostdin -v error -f rawvideo -pixel_format rgb24 -video_size 1226x740 -framerate 10 -i "$D/stereo.rgb" \
  -filter_complex 'crop=1226:370:0:0,scale=612:184,format=yuv420p,split=2[one][two]' \
  -map '[one]' -frames:v 80 -c:v libx264 -threads 2 -g 10 "$dir/drive.mp4" \
  -map '[two]' -frames:v 80 -c:v libvpx-vp9 -threads 2 -speed 6 -g 10 "$dir/drive.webm"
ffmpeg -nostdin -v error -i "$dir/drive.mp4" -i "$dir/audio.wav" -map 0:v -map 1:a -c:v copy -c:a aac -b:a 128k "$dir/av.mp4"
ffmpeg -nostdin -v error -f rawvideo -pixel_format rgb24 -video_size 1226x740 -framerate 10 -i "$D/stereo.rgb" \
  -i "$dir/audio.wav" -vf 'crop=1226:370:0:0,format=yuv420p' -frames:v 80 -c:v libx264 -threads 2 -g 10 \
  -c:a aac -b:a 128k "$dir/tail.mp4"
