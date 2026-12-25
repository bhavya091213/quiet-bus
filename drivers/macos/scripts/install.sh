#!/bin/bash
# Installs the "Quietbus Mic" device for every user of this Mac.
#
# Uses sudo to:
#   1. copy the built driver into /Library/Audio/Plug-Ins/HAL
#   2. move any earlier copy into your Library folder
#   3. restart Core Audio, which cuts off all sound for a moment
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/common.sh

built="build/QuietbusMic.driver"
require_normal_user
[[ -d "$built" ]] || { echo "Run scripts/build.sh first." >&2; exit 1; }
codesign --verify --strict "$built"
confirm "Install Quietbus Mic? All sound will stop for a moment, so leave any call first."

# Copy under a name Core Audio ignores, then swap it in.
staged="$installed.new-$(date +%s)"
sudo mkdir -p "$(dirname "$installed")"
sudo ditto "$built" "$staged"
sudo chown -R root:wheel "$staged"
sudo codesign --verify --strict "$staged"
if [[ -e "$installed" ]]; then
  move_installed_aside
fi
sudo mv "$staged" "$installed"
restart_core_audio

echo "Installed. \"Quietbus Mic\" should now be listed in Audio MIDI Setup."
