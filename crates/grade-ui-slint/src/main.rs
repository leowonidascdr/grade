#![forbid(unsafe_code)]

use slint::ComponentHandle;

fn main() -> Result<(), slint::PlatformError> {
    let window = grade_ui_slint::create_main_window()?;
    window.run()
}
