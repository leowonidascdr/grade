/// Only in a private, offline worker with no downloadable font catalogue.
/// In the pinned engine this invalidates glyph, layout, shape and outline
/// caches together. Never call it in an interactive editor.
pub fn reset_offline_caches() {
    tracedraw_text::fonts().offer_families(&[]);
}
