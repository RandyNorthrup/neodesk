# Copyright (c) 2026 Randy Northrup
# SPDX-License-Identifier: MIT
# Managed by NeoDesk OS Account Restrictions (H283).
# Routes HTTP/HTTPS traffic through the local per-UID domain filter proxy
# (127.0.0.1:3129) ONLY when the current non-root user has web filtering active.

__neodesk_restrictions_apply_proxy() {
    [ "$(id -u 2>/dev/null || echo 0)" -eq 0 ] && return 0
    _nd_user="$(id -un 2>/dev/null || printf '%s' "${USER:-}")"
    [ -n "$_nd_user" ] || return 0
    _nd_policy="/etc/neodesk/restrictions/${_nd_user}.toml"
    [ -r "$_nd_policy" ] || return 0

    if grep -Eq '^[[:space:]]*enabled[[:space:]]*=[[:space:]]*true([[:space:]]*(#.*)?)?$' "$_nd_policy" \
        && grep -Eq '^[[:space:]]*web_mode[[:space:]]*=[[:space:]]*"(allowlist|blocklist|block_all)"([[:space:]]*(#.*)?)?$' "$_nd_policy"; then
        export HTTP_PROXY="http://127.0.0.1:3129"
        export HTTPS_PROXY="http://127.0.0.1:3129"
        export http_proxy="http://127.0.0.1:3129"
        export https_proxy="http://127.0.0.1:3129"
        export NO_PROXY="localhost,127.0.0.1,::1"
        export no_proxy="localhost,127.0.0.1,::1"
    fi
    unset _nd_user _nd_policy
}

__neodesk_restrictions_apply_proxy
unset -f __neodesk_restrictions_apply_proxy
