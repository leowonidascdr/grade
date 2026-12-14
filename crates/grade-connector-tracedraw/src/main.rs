#![forbid(unsafe_code)]

mod economic_text;
mod engine;
mod ops;
mod rpc;

mod access;
mod launcher;

fn main() -> std::process::ExitCode {
    launcher::run()
}

#[cfg(test)]
mod tests {
    #[test]
    fn offline_reset_evicts_shaped_text_and_preserves_geometry() {
        use tracedraw_core::document::{TextSpan, text_outline::TextRequest};
        let fonts = tracedraw_text::fonts();
        let spans = [TextSpan::new("ÁVILA 007", "Arial", 20.)];
        let req = TextRequest {
            spans: &spans,
            frame: None,
            align: Default::default(),
            para: &Default::default(),
            on_path: None,
        };
        let path = fonts.outline_cached(&req);
        assert!(fonts.is_shaped(&req));
        super::economic_text::reset_offline_caches();
        assert!(!fonts.is_shaped(&req));
        assert_eq!(path, fonts.outline_cached(&req));
    }
}
