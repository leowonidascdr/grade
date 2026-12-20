#![forbid(unsafe_code)]

use grade_ui_slint::editor_port::IpcTraceDrawPort;
use slint::ComponentHandle;

fn main() -> Result<(), slint::PlatformError> {
    let (window, editor_handle) = grade_ui_slint::create_main_window_with_editor_port(Box::new(
        IpcTraceDrawPort::auto_discover(),
    ))?;
    let result = window.run();
    drop(window);
    editor_handle.shutdown();
    result
}
