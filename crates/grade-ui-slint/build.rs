fn main() -> Result<(), slint_build::CompileError> {
    println!("cargo:rerun-if-env-changed=PROFILE");
    println!("cargo:rerun-if-env-changed=SLINT_EMIT_DEBUG_INFO");

    let emit_debug_info = std::env::var("PROFILE").as_deref() == Ok("debug")
        || std::env::var("SLINT_EMIT_DEBUG_INFO").is_ok();

    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_debug_info(emit_debug_info);

    slint_build::compile_with_config("ui/main.slint", config)
}
