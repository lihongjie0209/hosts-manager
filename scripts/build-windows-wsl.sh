#!/usr/bin/env bash
# WSL with Windows SDK, cargo-xwin and the MSVC Rust target installed.
set -euo pipefail
cd "$(dirname "$0")/.."
sdk=$(wslpath -u 'C:\Program Files (x86)\Windows Kits\10\bin')
fxc=${FXC:-$(find "$sdk" -path '*/x64/fxc.exe' | sort -V | tail -1)}
[[ -x "$fxc" ]] || { echo 'Set FXC to the WSL path of Windows SDK fxc.exe' >&2; exit 1; }
renderer=$(cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc |
    python3 -c 'import json,sys,pathlib; print(next(pathlib.Path(p["manifest_path"]).parent for p in json.load(sys.stdin)["packages"] if p["name"]=="gpui_renderer_d3d11"))')
temp=$(powershell.exe -NoProfile -Command '[IO.Path]::GetTempPath()' | tr -d '\r')
dir=$(mktemp -d "$(wslpath -u "$temp")/hosts-shaders-XXXXXX")
export GPUI_SHADERS_DIR="$dir"
cp "$renderer/src/shaders.hlsl" "$dir/"
(
    cd "$dir"
    for module in quad opaque_quad shadow path_tile underline monochrome_sprite subpixel_sprite polychrome_sprite; do
        "$fxc" /nologo /T vs_4_1 /E "${module}_vertex" /Fo "${module}_vs.cso" /O3 shaders.hlsl
        "$fxc" /nologo /T ps_4_1 /E "${module}_fragment" /Fo "${module}_ps.cso" /O3 shaders.hlsl
    done
)
cargo xwin build --locked --target x86_64-pc-windows-msvc "$@"
