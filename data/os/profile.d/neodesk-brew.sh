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

# Interactive Bash completions for Homebrew-installed commands.
# Defense-in-depth: only source completion files when the directory and file are not
# world-writable and the file is owned by root, the current user, or a wheel administrator.
if [ -n "${BASH_VERSION:-}" ] && [ -n "${PS1:-}" ] && [ -d "/home/linuxbrew/.linuxbrew/etc/bash_completion.d" ] && [ ! -L "/home/linuxbrew/.linuxbrew/etc/bash_completion.d" ]; then
  __nd_brew_dir_mode="$(stat -c '%a' /home/linuxbrew/.linuxbrew/etc/bash_completion.d 2>/dev/null || echo 777)"
  case "$__nd_brew_dir_mode" in
    *[2367]) ;;
    *)
      __nd_brew_self_uid="$(id -u)"
      for __nd_brew_comp in /home/linuxbrew/.linuxbrew/etc/bash_completion.d/*; do
        [ -f "$__nd_brew_comp" ] && [ -r "$__nd_brew_comp" ] || continue
        __nd_brew_meta="$(stat -L -c '%u %U %a' "$__nd_brew_comp" 2>/dev/null || true)"
        [ -n "$__nd_brew_meta" ] || continue
        __nd_brew_uid="${__nd_brew_meta%% *}"
        __nd_brew_rest="${__nd_brew_meta#* }"
        __nd_brew_user="${__nd_brew_rest%% *}"
        __nd_brew_mode="${__nd_brew_rest#* }"
        case "$__nd_brew_mode" in
          *[2367]) continue ;;
        esac
        if [ "$__nd_brew_uid" = "0" ] || [ "$__nd_brew_uid" = "$__nd_brew_self_uid" ] || id -nG "$__nd_brew_user" 2>/dev/null | tr ' ' '\n' | grep -qx 'wheel'; then
          # shellcheck disable=SC1090
          . "$__nd_brew_comp"
        fi
      done
      ;;
  esac
  unset __nd_brew_dir_mode __nd_brew_self_uid __nd_brew_comp __nd_brew_meta __nd_brew_uid __nd_brew_rest __nd_brew_user __nd_brew_mode
fi
