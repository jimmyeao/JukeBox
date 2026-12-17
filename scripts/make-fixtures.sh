#!/usr/bin/env bash
# Generates small audio fixtures for the Rust tests (needs ffmpeg).
#   whole.* = 6s 441 Hz sine; a.* / b.* = the same signal split at exactly 3.000s
#   (sample 132300). Gapless playback of a+b must reproduce whole.
set -euo pipefail
F="$(dirname "$0")/../src-tauri/tests/fixtures"
mkdir -p "$F"
cd "$F"
q="-hide_banner -loglevel error -y"
src="sine=frequency=441:sample_rate=44100:duration=6"
ffmpeg $q -f lavfi -i "$src" -ac 2 whole.wav
for ext in flac mp3; do
  ffmpeg $q -i whole.wav "whole.$ext"
  ffmpeg $q -i whole.wav -af "atrim=end_sample=132300" "a.$ext"
  ffmpeg $q -i whole.wav -af "atrim=start_sample=132300,asetpts=PTS-STARTPTS" "b.$ext"
done
# Tagged file with cover art and embedded lyrics, plus an .lrc sidecar.
ffmpeg $q -f lavfi -i "testsrc=size=600x600:rate=1" -frames:v 1 cover.png
ffmpeg $q -i a.flac -i cover.png -map 0:a -map 1:v -c:a copy -c:v copy -disposition:v attached_pic \
  -metadata title="Test Title" -metadata artist="Test Artist" -metadata album="Test Album" \
  -metadata album_artist="Test Album Artist" -metadata genre="Electronic" -metadata date="2021-05-01" \
  -metadata track="3" -metadata LYRICS="line one
line two" tagged.flac
printf '[00:00.50]first\n[00:01.00]second\n[00:02.00]third\n' > synced.lrc
cp a.flac synced.flac
rm whole.wav
# music video: H.264 picture + AAC sound in MP4, 4 s
ffmpeg -hide_banner -loglevel error -y -f lavfi -i testsrc=size=640x360:rate=30 -f lavfi -i sine=frequency=440:sample_rate=44100 \
  -t 4 -c:v libx264 -pix_fmt yuv420p -c:a aac -b:a 128k -movflags +faststart video.mp4
ls -la
