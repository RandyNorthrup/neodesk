//! The packaged templates, read at build time from the Python package's `templates/` folder (one copy for both
//! implementations while both exist).

/// Every packaged template: (file name, text).
pub const TEMPLATES: [(&str, &str); 6] = [
    ("gtk3.css", include_str!("../../../../src/neodesk/theme/templates/gtk3.css")),
    ("gtk3-glass.css", include_str!("../../../../src/neodesk/theme/templates/gtk3-glass.css")),
    ("mako.conf", include_str!("../../../../src/neodesk/theme/templates/mako.conf")),
    ("hyprlock.conf", include_str!("../../../../src/neodesk/theme/templates/hyprlock.conf")),
    ("hyprtoolkit.conf", include_str!("../../../../src/neodesk/theme/templates/hyprtoolkit.conf")),
    ("waybar.css", include_str!("../../../../src/neodesk/theme/templates/waybar.css")),
];

/// A packaged template by its file name (`gtk3.css`, `mako.conf`, …).
#[must_use]
pub fn packaged(name: &str) -> Option<&'static str> {
    TEMPLATES.iter().find(|(file, _)| *file == name).map(|(_, text)| *text)
}
