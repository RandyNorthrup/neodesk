# SPDX-License-Identifier: MIT
# NeoDesk OS Homebrew integration for Fish shell (/etc/fish/conf.d/neodesk-brew.fish, #186).
# Disables analytics and appends Homebrew's bin/sbin to the END of PATH so system binaries keep priority.

set -gx HOMEBREW_NO_ANALYTICS 1
set -gx HOMEBREW_PREFIX /home/linuxbrew/.linuxbrew
set -gx HOMEBREW_CELLAR /home/linuxbrew/.linuxbrew/Cellar
set -gx HOMEBREW_REPOSITORY /home/linuxbrew/.linuxbrew/Homebrew

if not contains -- /home/linuxbrew/.linuxbrew/bin $PATH
    set -gx PATH $PATH /home/linuxbrew/.linuxbrew/bin
end
if not contains -- /home/linuxbrew/.linuxbrew/sbin $PATH
    set -gx PATH $PATH /home/linuxbrew/.linuxbrew/sbin
end
if not contains -- /usr/lib/neodesk/bin $PATH
    set -gx PATH $PATH /usr/lib/neodesk/bin
end

if test -d /home/linuxbrew/.linuxbrew/share
    if set -q XDG_DATA_DIRS
        if not string match -q '*/home/linuxbrew/.linuxbrew/share*' -- "$XDG_DATA_DIRS"
            set -gx XDG_DATA_DIRS "$XDG_DATA_DIRS:/home/linuxbrew/.linuxbrew/share"
        end
    else
        set -gx XDG_DATA_DIRS "/usr/local/share:/usr/share:/home/linuxbrew/.linuxbrew/share"
    end
end

if status is-interactive
    if test -d /home/linuxbrew/.linuxbrew/share/fish/completions
        set -ga fish_complete_path /home/linuxbrew/.linuxbrew/share/fish/completions
    end
    if test -d /home/linuxbrew/.linuxbrew/share/fish/vendor_completions.d
        set -ga fish_complete_path /home/linuxbrew/.linuxbrew/share/fish/vendor_completions.d
    end
end
