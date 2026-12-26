#!/bin/bash
# Install, update or remove Kinokiln on an Apple Silicon Mac.
#
#   install.sh               install, or update an existing installation
#   install.sh --uninstall   remove the program (your films and models stay)
#
# Options for `kinokiln setup` can follow, for example: install.sh --models none
#
# The program goes to ~/Kinokiln/app and is linked as ~/.local/bin/kinokiln. KINOKILN_URL installs
# another archive (a file:// address works).
set -euo pipefail

KINOKILN_HOME=${KINOKILN_HOME:-$HOME/Kinokiln}
URL=${KINOKILN_URL:-https://github.com/rgupta443/kinokiln/releases/latest/download/kinokiln-macos-arm64.tar.gz}
APP=$KINOKILN_HOME/app
LINK=$HOME/.local/bin/kinokiln

say() { printf '%s\n' "$*"; }
die() { printf 'Kinokiln was not installed: %s\n' "$*" >&2; exit 1; }

find_tool() {
  local dir
  command -v "$1" && return
  for dir in /opt/homebrew/bin /usr/local/bin "$HOME/.local/bin"; do
    if [ -x "$dir/$1" ]; then echo "$dir/$1"; return; fi
  done
  return 1
}

uninstall() {
  local skill claude
  if [ ! -x "$APP/bin/kinokiln" ]; then say "Kinokiln is not installed in $APP."; exit 0; fi
  "$APP/bin/kinokiln" stop || die "it is busy; wait for its jobs to finish, or run: $APP/bin/kinokiln stop --force"
  if claude=$(find_tool claude); then "$claude" mcp remove --scope user kinokiln >/dev/null 2>&1 || true; fi
  for skill in "$HOME"/.claude/skills/*; do
    case "$(readlink "$skill" || true)" in "$APP"/*) rm "$skill" ;; esac
  done
  case "$(readlink "$LINK" || true)" in "$APP"/*) rm "$LINK" ;; esac
  rm -rf "$APP"
  say "Kinokiln is removed. Your films, projects and models are still in $KINOKILN_HOME."
}

install() {
  local tmp new uv
  [ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || die "it needs a Mac with Apple Silicon (M1 or later)."
  [ "$(sw_vers -productVersion | cut -d. -f1)" -ge 14 ] || die "it needs macOS 14 or later."
  xcode-select -p >/dev/null 2>&1 || die "it needs Apple's command line tools. Run: xcode-select --install"
  if ! find_tool ffmpeg >/dev/null || ! find_tool ffprobe >/dev/null; then
    find_tool brew >/dev/null || die "it needs ffmpeg. Install Homebrew (https://brew.sh), then run this again."
    say "Installing ffmpeg with Homebrew"
    "$(find_tool brew)" install ffmpeg
  fi

  tmp=$(mktemp -d)
  # shellcheck disable=SC2064 # the folder of now, not of later
  trap "rm -rf '$tmp'" EXIT
  say "Downloading Kinokiln"
  curl -fL --progress-bar "$URL" -o "$tmp/kinokiln.tar.gz" || die "the download failed: $URL"
  curl -fsSL "$URL.sha256" -o "$tmp/sum" || die "the checksum could not be downloaded: $URL.sha256"
  [ "$(shasum -a 256 < "$tmp/kinokiln.tar.gz" | cut -d' ' -f1)" = "$(cut -d' ' -f1 < "$tmp/sum")" ] ||
    die "the download is damaged (its checksum is wrong). Try again."
  tar xzf "$tmp/kinokiln.tar.gz" -C "$tmp"
  new=$tmp/kinokiln-macos-arm64
  "$new/bin/kinokiln" --version >/dev/null || die "the program does not start on this Mac."

  if ! uv=$(find_tool uv); then
    say "Installing uv, which manages Python for Kinokiln"
    curl -LsSf https://astral.sh/uv/install.sh | env UV_NO_MODIFY_PATH=1 sh
    uv=$(find_tool uv) || die "uv could not be installed."
  fi

  if [ -x "$APP/bin/kinokiln" ]; then
    "$APP/bin/kinokiln" stop || die "Kinokiln is busy. Wait for its jobs to finish, then run this again."
  fi
  mkdir -p "$APP" "$(dirname "$LINK")"
  # Keeps the Python environments of an earlier version: setup updates them.
  rsync -a --delete --exclude .venv "$new/" "$APP/"
  if [ -e "$LINK" ] && [ ! -L "$LINK" ]; then
    say "note: $LINK is another program; run Kinokiln as $APP/bin/kinokiln"
  else
    ln -sfn "$APP/bin/kinokiln" "$LINK"
  fi

  say "Setting up Python"
  # The questions need the keyboard, which is not standard input in `curl ... | bash`.
  if [ ! -t 0 ] && { : < /dev/tty; } 2>/dev/null; then exec 3</dev/tty; else exec 3<&0; fi
  "$APP/bin/kinokiln" setup --claude "$@" <&3
  say ""
  say "Kinokiln is installed. Start a new Claude Code session and ask for an image or a film."
  case ":$PATH:" in
    *":$(dirname "$LINK"):"*) ;;
    *) say "To use the kinokiln command yourself, add ~/.local/bin to your PATH." ;;
  esac
}

if [ "${1:-}" = --uninstall ]; then uninstall; else install "$@"; fi
