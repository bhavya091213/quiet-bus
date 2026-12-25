#!/bin/bash
# Redraws Quietbus.icns. Only needed after a change to draw.swift.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

iconset="$(new_work_dir icon)/Quietbus.iconset"
mkdir "$iconset"
swift "$here/icon/draw.swift" "$iconset"
iconutil --convert icns --output "$here/icon/Quietbus.icns" "$iconset"
echo "Drew $here/icon/Quietbus.icns from $iconset"
