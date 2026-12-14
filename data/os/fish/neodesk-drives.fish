# SPDX-License-Identifier: MIT
# NeoDesk OS native Windows-style drive-letter support for Fish shell (/etc/fish/conf.d/neodesk-drives.fish).

if status is-interactive
    function __neodesk_drive_root --argument-names letter
        set -l dir (test -n "$XDG_RUNTIME_DIR"; and echo "$XDG_RUNTIME_DIR"; or echo "/run/user/"(id -u))"/neodesk/drives"
        if test -L "$dir/$letter"
            readlink -f "$dir/$letter"
            return 0
        end
        if test "$letter" = "C"
            echo "/"
            return 0
        end
        if type -q neodesk
            neodesk drives path "$letter:" 2>/dev/null
            return $status
        end
        return 1
    end

    for l in C D E F G H I J K L M N O P Q R S T U V W X Y Z
        set -l lo (string lower $l)
        eval "function $l:; set -l t (__neodesk_drive_root $l); and cd \$t; or echo 'neodesk: drive $l: is not mounted' >&2; end"
        eval "function $lo:; set -l t (__neodesk_drive_root $l); and cd \$t; or echo 'neodesk: drive $l: is not mounted' >&2; end"
    end

    function drives --description "List mounted NeoDesk drive letters"
        neodesk drives list
    end
end
