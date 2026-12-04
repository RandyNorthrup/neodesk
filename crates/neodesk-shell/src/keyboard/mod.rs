//! Native On-Screen Keyboard (`neodesk keyboard`, `zwp_virtual_keyboard_v1`).

pub mod layout;
pub mod virtual_kb;
pub mod window;

pub use window::OnScreenKeyboard;
