//! The theme engine: the five themes' tokens and colour maths ([`model`]), turning a user's colour literals into
//! references ([`literals`]), the renderers ([`render`], [`templates`]) and applying a theme to the desktop with
//! one-time backups and byte-identical restore ([`apply`]).

pub mod apply;
pub mod literals;
pub mod model;
mod pattern;
pub mod recolour;
pub mod render;
pub mod templates;
