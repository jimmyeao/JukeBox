#!/usr/bin/env bash
# Download the Beat This! models AutoMix uses to check beats (MIT, from
# danigb/beat-this-rs, a Rust port of CPJKU's Beat This!) into
# src-tauri/models, and check them against known checksums. The release
# workflow runs this before building; run it once for local builds too.
set -euo pipefail
dir="$(cd "$(dirname "$0")/.." && pwd)/src-tauri/models"
mkdir -p "$dir"

fetch() { # name url sha256
  local name=$1 url=$2 sum=$3 file="$dir/$1"
  if [ -f "$file" ] && echo "$sum  $file" | sha256sum -c --status 2>/dev/null; then
    echo "$name: already there"
    return
  fi
  echo "$name: downloading"
  curl -fsSL --retry 3 -o "$file.part" "$url"
  echo "$sum  $file.part" | sha256sum -c --status || { echo "$name: checksum mismatch" >&2; rm -f "$file.part"; exit 1; }
  mv "$file.part" "$file"
}

fetch beat_this.onnx \
  https://github.com/danigb/beat-this-rs/releases/download/model-large/beat_this.onnx \
  5f810debe53459b559127fb55bbad40035bb47cc567b20e501670f968c770f02
fetch mel_spectrogram.onnx \
  https://raw.githubusercontent.com/danigb/beat-this-rs/v1.0.0/models/mel_spectrogram.onnx \
  fdd59e65c515331308e4c8841edf99972deca646bdf6197744c2a5b7755e3de9
