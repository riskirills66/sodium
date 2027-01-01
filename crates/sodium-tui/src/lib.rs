//! Terminal-attached (TUI) client: host terminal modes, ANSI grid rendering, input decoding,
//! keymap state and Kitty graphics forwarding (R9, R10, R13, R19, R20, R41–R46).

pub mod client;
pub mod kitty;
pub mod render;
pub mod term;

pub use client::{TuiError, attach};
