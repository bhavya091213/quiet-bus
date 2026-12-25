# Shared by install.sh and uninstall.sh. Not meant to be run.

readonly installed="/Library/Audio/Plug-Ins/HAL/QuietbusMic.driver"
readonly retired_dir="$HOME/Library/Application Support/Quietbus/retired-drivers"

require_normal_user() {
  if [[ $EUID -eq 0 ]]; then
    echo "Run this without sudo. It asks for your password when it needs it." >&2
    exit 1
  fi
}

confirm() {
  local answer
  read -r -p "$1 [y/N] " answer
  [[ "$answer" == [yY] ]] || { echo "Nothing was changed."; exit 1; }
}

# Moves the installed driver out of the way. Never deletes it.
move_installed_aside() {
  local target
  mkdir -p "$retired_dir"
  target="$(mktemp -d "$retired_dir/$(date +%Y%m%d-%H%M%S)-XXXXXX")"
  sudo mv "$installed" "$target/"
  echo "Moved the old driver to $target"
}

# macOS starts coreaudiod again by itself.
restart_core_audio() {
  sudo killall coreaudiod ||
    echo "Could not restart Core Audio. Restart the Mac to finish." >&2
}
