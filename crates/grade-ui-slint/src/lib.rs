#![deny(unsafe_code)]
//! Slint desktop UI adapter for Grade (Global Shell, Design System, Editor & Diagnostics,
//! and Projects & Local SQLite Persistence).
//!
//! Hexagonal boundary: this crate projects state into `.slint` and forwards user intents
//! to Rust handlers without embedding domain rules inside `.slint` files or linking editor
//! engine crates directly.
//!
//! Note: `#![deny(unsafe_code)]` is used at crate root instead of `forbid` solely because
//! Slint's code generator emits `#[allow(unsafe_code)]` inside `ItemTreeVTable_static!`.
//! Handwritten Rust modules (`shell_vm`, `editor_port`, `editor_vm`, `workspace_port`,
//! `workspace_vm`, `catalog_icons`, `catalog_vm`, `main`) remain strictly `#![forbid(unsafe_code)]`.

mod generated {
    slint::include_modules!();
}

pub use generated::*;
pub mod catalog_icons;
pub mod catalog_vm;
pub mod demand_vm;
pub mod editor_port;
pub mod editor_vm;
pub mod import_vm;
pub mod shell_vm;
pub mod workspace_port;
pub mod workspace_vm;

pub use editor_vm::EditorControllerHandle;
pub use workspace_vm::WorkspaceControllerHandle;

/// Unified shutdown and test-synchronization handle for all background UI coordinator threads.
#[derive(Clone)]
pub struct AppControllerHandles {
    pub editor: EditorControllerHandle,
    pub workspace: WorkspaceControllerHandle,
}

impl AppControllerHandles {
    /// Cooperatively stops and joins both the editor IPC and SQLite workspace worker threads.
    pub fn shutdown(&self) {
        self.editor.shutdown();
        self.workspace.shutdown();
    }
}

/// Instantiates [`MainWindow`] with the default out-of-process TraceDraw IPC port and an isolated
/// ephemeral SQLite workspace (safe for headless tests without touching the user's home directory).
///
/// # Errors
///
/// Returns a [`slint::PlatformError`] if the active Slint backend fails to initialize the window.
pub fn create_main_window() -> Result<MainWindow, slint::PlatformError> {
    let workspace_port = workspace_port::SqliteWorkspacePort::open_ephemeral()
        .map_err(slint::PlatformError::Other)?;
    let (window, _handles) = create_main_window_with_ports(
        Box::new(editor_port::IpcTraceDrawPort::auto_discover()),
        Box::new(workspace_port),
    )?;
    Ok(window)
}

/// Instantiates [`MainWindow`] with an injected [`editor_port::EditorDiagnosticPort`] and an
/// isolated ephemeral SQLite workspace, returning the editor coordinator handle.
///
/// # Errors
///
/// Returns a [`slint::PlatformError`] if the active Slint backend fails to initialize the window.
pub fn create_main_window_with_editor_port(
    port: Box<dyn editor_port::EditorDiagnosticPort>,
) -> Result<(MainWindow, EditorControllerHandle), slint::PlatformError> {
    let workspace_port = workspace_port::SqliteWorkspacePort::open_ephemeral()
        .map_err(slint::PlatformError::Other)?;
    let (window, handles) = create_main_window_with_ports(port, Box::new(workspace_port))?;
    Ok((window, handles.editor))
}

/// Instantiates [`MainWindow`] with explicit [`editor_port::EditorDiagnosticPort`] and
/// [`workspace_port::WorkspacePersistencePort`] implementations, returning handles to both
/// dedicated background worker threads.
///
/// # Errors
///
/// Returns a [`slint::PlatformError`] if the active Slint backend fails to initialize the window.
pub fn create_main_window_with_ports(
    editor_port: Box<dyn editor_port::EditorDiagnosticPort>,
    workspace_port: Box<dyn workspace_port::WorkspacePersistencePort>,
) -> Result<(MainWindow, AppControllerHandles), slint::PlatformError> {
    let window = MainWindow::new()?;
    shell_vm::bind_shell_callbacks(&window);
    let editor = editor_vm::bind_editor_callbacks(&window, editor_port);
    let workspace = workspace_vm::bind_workspace_callbacks(&window, workspace_port);
    Ok((window, AppControllerHandles { editor, workspace }))
}
