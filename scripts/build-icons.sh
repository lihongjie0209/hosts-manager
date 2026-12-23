#!/usr/bin/env bash
# Build the committed Windows resources from the vector original using ImageMagick.
set -euo pipefail
cd "$(dirname "$0")/.."
convert -background none -density 384 assets/hosts-manager.svg -resize 256x256 -depth 8 assets/hosts-manager.png
for name in hosts-manager paused; do
    flags=()
    if [[ "$name" == paused ]]; then flags=(-colorspace Gray -colorspace sRGB); fi
    convert assets/hosts-manager.png "${flags[@]}" -define icon:auto-resize=256,128,64,48,40,32,24,20,16 "assets/$name.ico"
done
