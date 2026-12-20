#![deny(unsafe_code)]
//! Slint desktop UI adapter for Grade (Global Shell, Design System, and Editor & Diagnostics).
//!
//! Hexagonal boundary: this crate projects state into `.slint` and forwards user intents
//! to Rust handlers without embedding domain rules inside `.slint` files or linking editor
//! engine crates directly.
//!
//! Note: `#![deny(unsafe_code)]` is used at crate root instead of `forbid` solely because
//! Slint's code generator emits `#[allow(unsafe_code)]` inside `ItemTreeVTable_static!`.
//! Handwritten Rust modules (`shell_vm`, `editor_port`, `editor_vm`, `main`) remain strictly
//! `#![forbid(unsafe_code)]`.

mod generated {
    slint::include_modules!();
}

pub use generated::*;
pub mod editor_port;
pub mod editor_vm;
pub mod shell_vm;

pub use editor_vm::EditorControllerHandle;

/// Instantiates [`MainWindow`] with the default out-of-process TraceDraw IPC connector port
/// and binds all Global Shell and Editor & Diagnostics callbacks.
///
/// # Errors
///
/// Returns a [`slint::PlatformError`] if the active Slint backend fails to initialize the window.
pub fn create_main_window() -> Result<MainWindow, slint::PlatformError> {
    let (window, _editor_handle) = create_main_window_with_editor_port(Box::new(
        editor_port::IpcTraceDrawPort::auto_discover(),
    ))?;
    Ok(window)
}

/// Instantiates [`MainWindow`] with an injected [`editor_port::EditorDiagnosticPort`]
/// (used in tests and custom connector wiring) and returns the background coordinator handle.
///
/// # Errors
///
/// Returns a [`slint::PlatformError`] if the active Slint backend fails to initialize the window.
pub fn create_main_window_with_editor_port(
    port: Box<dyn editor_port::EditorDiagnosticPort>,
) -> Result<(MainWindow, EditorControllerHandle), slint::PlatformError> {
    let window = MainWindow::new()?;
    shell_vm::bind_shell_callbacks(&window);
    let handle = editor_vm::bind_editor_callbacks(&window, port);
    Ok((window, handle))
}
