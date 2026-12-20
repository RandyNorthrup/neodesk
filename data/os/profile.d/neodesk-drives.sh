# Copyright (c) 2026 Randy Northrup
# SPDX-License-Identifier: MIT
# NeoDesk OS native Windows-style drive-letter support for Bash and Zsh terminals.
# Installed to /etc/profile.d/neodesk-drives.sh and sourced automatically by NeoDesk Terminal.
# Enables `D:`, `cd D:\Projects`, `ls E:/Photos`, `cat D:\notes.txt`, `cp C:\... E:\...`, and `drives`.

# Expose Windows CLI tools installed via `winget` / `choco` directly on PATH.
__neodesk_compat_bin="${XDG_DATA_HOME:-$HOME/.local/share}/neodesk/compat/bin"
case ":${PATH}:" in
  *":${__neodesk_compat_bin}:"*) ;;
  *) [ -d "${__neodesk_compat_bin}" ] && export PATH="${PATH}:${__neodesk_compat_bin}" ;;
esac
unset __neodesk_compat_bin

# Only activate in interactive shells (never alter non-interactive build/system scripts).
case "$-" in
  *i*) ;;
  *) return 0 2>/dev/null || exit 0 ;;
esac

__neodesk_drive_root() {
  local _letter="$1"
  local _dir="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/neodesk/drives"
  local _link="$_dir/$_letter"
  if [ -L "$_link" ] || [ -d "$_link" ]; then
    readlink -f "$_link" 2>/dev/null && return 0
  fi
  if [ "$_letter" = "C" ]; then
    printf '/\n'
    return 0
  fi
  if command -v neodesk >/dev/null 2>&1; then
    neodesk drives path "${_letter}:" 2>/dev/null && return 0
  fi
  return 1
}

__neodesk_resolve_drive_arg() {
  local _arg="$1"
  case "$_arg" in
    [A-Za-z]:|[A-Za-z]:/*|[A-Za-z]:\\*)
      local _raw="${_arg%%:*}"
      local _letter
      _letter=$(printf '%s' "$_raw" | tr '[:lower:]' '[:upper:]')
      local _rest="${_arg#?:}"
      _rest="${_rest//\\//}"
      local _root
      _root=$(__neodesk_drive_root "$_letter") || {
        printf '%s' "$_arg"
        return 1
      }
      _rest="${_rest#/}"
      if [ -z "$_rest" ]; then
        printf '%s' "$_root"
      elif [ "$_root" = "/" ]; then
        printf '/%s' "$_rest"
      else
        printf '%s/%s' "${_root%/}" "$_rest"
      fi
      return 0
      ;;
    *)
      printf '%s' "$_arg"
      return 0
      ;;
  esac
}

__neodesk_switch_drive() {
  local _letter="$1"
  local _target
  if ! _target=$(__neodesk_drive_root "$_letter"); then
    printf 'neodesk: drive %s: is not mounted (run `drives` to see mounted drives)\n' "$_letter" >&2
    return 1
  fi
  builtin cd "$_target"
}

# Define C:..Z: and c:..z: commands so typing `D:` switches directly to drive D:.
for _nd_l in C D E F G H I J K L M N O P Q R S T U V W X Y Z; do
  _nd_lo=$(printf '%s' "$_nd_l" | tr '[:upper:]' '[:lower:]')
  eval "${_nd_l}:() { __neodesk_switch_drive ${_nd_l}; }"
  eval "${_nd_lo}:() { __neodesk_switch_drive ${_nd_l}; }"
done
unset _nd_l _nd_lo

# Wrap `cd` so `cd D:`, `cd D:\Projects`, `cd e:/Photos` work seamlessly with zero forks for normal POSIX paths.
cd() {
  if [ "$#" -eq 1 ]; then
    case "$1" in
      [A-Za-z]:|[A-Za-z]:/*|[A-Za-z]:\\*)
        local _resolved
        if ! _resolved=$(__neodesk_resolve_drive_arg "$1"); then
          printf 'cd: drive %s is not mounted\n' "${1%%:*}:" >&2
          return 1
        fi
        builtin cd "$_resolved"
        return $?
        ;;
    esac
  fi
  builtin cd "$@"
}

# Translate any `[A-Za-z]:` path arguments transparently for everyday file commands (zero overhead on POSIX args).
__neodesk_run_with_drives() {
  local _cmd="$1"
  shift
  local _has_drive=0
  local _a
  for _a in "$@"; do
    case "$_a" in
      [A-Za-z]:|[A-Za-z]:/*|[A-Za-z]:\\*)
        _has_drive=1
        break
        ;;
    esac
  done
  if [ "$_has_drive" -eq 0 ]; then
    command "$_cmd" "$@"
    return $?
  fi
  local _out=()
  for _a in "$@"; do
    case "$_a" in
      [A-Za-z]:|[A-Za-z]:/*|[A-Za-z]:\\*)
        _out+=("$(__neodesk_resolve_drive_arg "$_a")")
        ;;
      *)
        _out+=("$_a")
        ;;
    esac
  done
  command "$_cmd" "${_out[@]}"
}

for _nd_cmd in ls cat head tail cp mv rm mkdir rmdir touch stat file find du df tree realpath open xdg-open; do
  unalias "$_nd_cmd" 2>/dev/null || true
  if [ "$_nd_cmd" = "ls" ]; then
    eval 'ls() { __neodesk_run_with_drives ls --color=auto "$@"; }'
  else
    eval "${_nd_cmd}() { __neodesk_run_with_drives ${_nd_cmd} \"\$@\"; }"
  fi
done
unset _nd_cmd

drives() {
  if command -v neodesk >/dev/null 2>&1; then
    neodesk drives list
  else
    local _dir="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/neodesk/drives"
    for _l in C D E F G H I J K L M N O P Q R S T U V W X Y Z; do
      [ -L "$_dir/$_l" ] && printf '%s:  ->  %s\n' "$_l" "$(readlink -f "$_dir/$_l")"
    done
  fi
}
