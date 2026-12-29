# shellcheck shell=sh
# Copyright (c) 2026 Randy Northrup
# SPDX-License-Identifier: MIT
# NeoDesk OS Homebrew shell integration (/etc/profile.d/neodesk-brew.sh, #186).
# - Disables Homebrew telemetry unconditionally (`HOMEBREW_NO_ANALYTICS=1`).
# - Appends Homebrew's bin/sbin directories to the END of PATH so Arch / NeoDesk
#   system programs (e.g. ffmpeg, dbus, python) always keep priority.
# - Exposes Homebrew's share directory in XDG_DATA_DIRS so graphical apps appear in
#   the NeoDesk launcher.

export HOMEBREW_NO_ANALYTICS=1
export HOMEBREW_PREFIX="/home/linuxbrew/.linuxbrew"
export HOMEBREW_CELLAR="/home/linuxbrew/.linuxbrew/Cellar"
export HOMEBREW_REPOSITORY="/home/linuxbrew/.linuxbrew/Homebrew"

case ":${PATH}:" in
  *":/home/linuxbrew/.linuxbrew/bin:"*) ;;
  *) export PATH="${PATH}:/home/linuxbrew/.linuxbrew/bin" ;;
esac
case ":${PATH}:" in
  *":/home/linuxbrew/.linuxbrew/sbin:"*) ;;
  *) export PATH="${PATH}:/home/linuxbrew/.linuxbrew/sbin" ;;
esac
# Fallback lazy-bootstrapper AFTER Homebrew's own bin so `brew doctor` sees zero shadowing once installed.
case ":${PATH}:" in
  *":/usr/lib/neodesk/bin:"*) ;;
  *) export PATH="${PATH}:/usr/lib/neodesk/bin" ;;
esac

if [ -d "/home/linuxbrew/.linuxbrew/share" ]; then
  case ":${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:" in
    *":/home/linuxbrew/.linuxbrew/share:"*) ;;
    *) export XDG_DATA_DIRS="${XDG_DATA_DIRS:-/usr/local/share:/usr/share}:/home/linuxbrew/.linuxbrew/share" ;;
  esac
fi

if [ -d "/home/linuxbrew/.linuxbrew/share/man" ]; then
  case ":${MANPATH:-}:" in
    *":/home/linuxbrew/.linuxbrew/share/man:"*) ;;
    *) export MANPATH="${MANPATH:-}:/home/linuxbrew/.linuxbrew/share/man" ;;
  esac
fi

if [ -d "/home/linuxbrew/.linuxbrew/share/info" ]; then
  case ":${INFOPATH:-}:" in
    *":/home/linuxbrew/.linuxbrew/share/info:"*) ;;
    *) export INFOPATH="${INFOPATH:-}:/home/linuxbrew/.linuxbrew/share/info" ;;
  esac
fi

# Interactive Bash completions for Homebrew-installed commands (zero cost when absent).
if [ -n "${BASH_VERSION:-}" ] && [ -n "${PS1:-}" ] && [ -d "/home/linuxbrew/.linuxbrew/etc/bash_completion.d" ]; then
  for __nd_brew_comp in /home/linuxbrew/.linuxbrew/etc/bash_completion.d/*; do
    # shellcheck disable=SC1090
    [ -r "$__nd_brew_comp" ] && . "$__nd_brew_comp"
  done
  unset __nd_brew_comp
fi
