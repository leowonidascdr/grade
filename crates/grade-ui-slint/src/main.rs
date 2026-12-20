#![forbid(unsafe_code)]

use grade_ui_slint::editor_port::IpcTraceDrawPort;
use grade_ui_slint::workspace_port::SqliteWorkspacePort;
use slint::ComponentHandle;

fn main() -> Result<(), slint::PlatformError> {
    let workspace_port =
        SqliteWorkspacePort::default_user_workspace().map_err(slint::PlatformError::Other)?;
    let (window, handles) = grade_ui_slint::create_main_window_with_ports(
        Box::new(IpcTraceDrawPort::auto_discover()),
        Box::new(workspace_port),
    )?;
    let result = window.run();
    drop(window);
    handles.shutdown();
    result
}
