#!/bin/bash
# Removes the "Quietbus Mic" device by moving the driver into your Library
# folder. Nothing is deleted. Uses sudo for the move and to restart Core Audio,
# which cuts off all sound for a moment.
set -euo pipefail
# Quietbus.app carries a copy of this file and common.sh, side by side.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

require_normal_user
[[ -e "$installed" ]] || { echo "Quietbus Mic is not installed."; exit 0; }
confirm "Uninstall Quietbus Mic? All sound will stop for a moment, so leave any call first."

move_installed_aside
restart_core_audio
echo "Uninstalled."
