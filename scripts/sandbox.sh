#!/bin/sh
set -eu
exec "$(dirname "$0")/hosts-manager" --sandbox "${XDG_DATA_HOME:-$HOME/.local/share}/hosts-manager-demo" "$@"
