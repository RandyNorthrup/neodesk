-- Fixture modelled on a real Lua Hyprland config: borders and glow use the Rose Gold palette.
hl.config({
    general = {
        border_size = 2,
        col = {
            active_border   = { colors = { "rgba(b76e79ff)", "rgba(e0bfb8ff)" }, angle = 45 },
            inactive_border = "rgba(595959aa)",
        },
    },
    decoration = {
        glow = { enabled = true, range = 12, color = "rgba(b76e79cc)", color_inactive = "rgba(00000000)" },
    },
})
