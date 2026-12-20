#![deny(unsafe_code)]
//! Slint desktop UI adapter for Grade (UI-01 Global Shell & Design System foundation).
//!
//! Hexagonal boundary: this crate projects state into `.slint` and forwards user intents
//! to Rust handlers without embedding domain rules inside `.slint` files.
//!
//! Note: `#![deny(unsafe_code)]` is used at crate root instead of `forbid` solely because
//! Slint's code generator emits `#[allow(unsafe_code)]` inside `ItemTreeVTable_static!`.
//! Handwritten Rust modules (`shell_vm`, `main`) remain strictly `#![forbid(unsafe_code)]`.

mod generated {
    slint::include_modules!();
}

pub use generated::*;
pub mod shell_vm;

/// Instantiates [`MainWindow`] and binds all Global Shell callbacks.
///
/// # Errors
///
/// Returns a [`slint::PlatformError`] if the active Slint backend fails to initialize the window.
pub fn create_main_window() -> Result<MainWindow, slint::PlatformError> {
    let window = MainWindow::new()?;
    shell_vm::bind_shell_callbacks(&window);
    Ok(window)
}
