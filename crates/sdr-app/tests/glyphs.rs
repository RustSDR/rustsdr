//! Every non-ASCII character in the UI sources must exist in the bundled fonts,
//! otherwise users see empty boxes (and the offscreen renderer panics).

use eframe::egui::{self, FontId};

#[test]
fn ui_symbols_have_glyphs() {
    // Every source file of the app, so a new screen is checked without being listed here.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<std::path::PathBuf> = ["src", "src/ui"]
        .iter()
        .flat_map(|d| std::fs::read_dir(root.join(d)).unwrap())
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    // Z-Wave summaries are shown as they come from the decoder.
    files.push(root.join("../../plugins/channels/packets/src/zwave_cc.rs"));
    let sources: Vec<(String, String)> = files.iter().map(|p| (p.display().to_string(), std::fs::read_to_string(p).unwrap())).collect();
    let ctx = egui::Context::default();
    ctx.run_ui(Default::default(), |_| {})
        .textures_delta
        .clear();
    let mut missing: Vec<(char, String)> = Vec::new();
    for (name, src) in &sources {
        // Only look inside string literals, not comments.
        for line in src.lines().filter(|l| !l.trim_start().starts_with("//")) {
            for part in line.split('"').skip(1).step_by(2) {
                for c in part.chars().filter(|c| !c.is_ascii()) {
                    if !missing.iter().any(|m| m.0 == c)
                        && !ctx.fonts_mut(|f| f.has_glyph(&FontId::proportional(14.0), c))
                    {
                        missing.push((c, name.rsplit('/').next().unwrap_or(name).to_string()));
                    }
                }
            }
        }
    }
    assert!(missing.is_empty(), "no glyph for: {missing:?}");
}
