//! Fonts built into CADCraft Survey (licences in `bundled/licenses/`): Liberation Sans, Serif and
//! Mono, Carlito and Caladea, PT Sans Narrow, B612, Architects Daughter and Noto Sans (SIL OFL
//! 1.1), and DejaVu Sans, Serif and Sans Mono (Bitstream Vera licence).
//!
//! The web build has no system fonts, so without these its only text font was the built-in
//! stroke font. Liberation Sans, Serif and Mono have the same character widths as Arial, Times
//! New Roman and Courier New, so drawings naming those fonts keep their layout where the fonts
//! are missing ([`alias`]). A text style stores the file name (`LiberationSans-Regular.ttf`),
//! which desktop CAD programs with the Liberation fonts installed also find.

/// A built-in font file.
pub struct BundledFont {
    /// The file name a text style stores.
    pub file: &'static str,
    /// The name shown in font lists.
    pub display: &'static str,
    pub bytes: &'static [u8],
}

macro_rules! font {
    ($file:literal, $display:literal) => {
        BundledFont { file: $file, display: $display, bytes: include_bytes!(concat!("../bundled/", $file)) }
    };
}

/// The built-in fonts, in list order.
pub static BUNDLED: &[BundledFont] = &[
    font!("LiberationSans-Regular.ttf", "Liberation Sans (Arial)"),
    font!("LiberationSans-Bold.ttf", "Liberation Sans Bold (Arial Bold)"),
    font!("LiberationSans-Italic.ttf", "Liberation Sans Italic (Arial Italic)"),
    font!("LiberationSans-BoldItalic.ttf", "Liberation Sans Bold Italic"),
    font!("LiberationSerif-Regular.ttf", "Liberation Serif (Times New Roman)"),
    font!("LiberationSerif-Bold.ttf", "Liberation Serif Bold"),
    font!("LiberationSerif-Italic.ttf", "Liberation Serif Italic"),
    font!("LiberationSerif-BoldItalic.ttf", "Liberation Serif Bold Italic"),
    font!("LiberationMono-Regular.ttf", "Liberation Mono (Courier New)"),
    font!("LiberationMono-Bold.ttf", "Liberation Mono Bold"),
    font!("LiberationMono-Italic.ttf", "Liberation Mono Italic"),
    font!("LiberationMono-BoldItalic.ttf", "Liberation Mono Bold Italic"),
    font!("Carlito-Regular.ttf", "Carlito (Calibri)"),
    font!("Carlito-Bold.ttf", "Carlito Bold (Calibri Bold)"),
    font!("Carlito-Italic.ttf", "Carlito Italic"),
    font!("Carlito-BoldItalic.ttf", "Carlito Bold Italic"),
    font!("Caladea-Regular.ttf", "Caladea (Cambria)"),
    font!("Caladea-Bold.ttf", "Caladea Bold (Cambria Bold)"),
    font!("Caladea-Italic.ttf", "Caladea Italic"),
    font!("Caladea-BoldItalic.ttf", "Caladea Bold Italic"),
    font!("PTSansNarrow-Regular.ttf", "PT Sans Narrow (narrow labels)"),
    font!("PTSansNarrow-Bold.ttf", "PT Sans Narrow Bold"),
    font!("B612-Regular.ttf", "B612 (technical)"),
    font!("B612-Bold.ttf", "B612 Bold"),
    font!("ArchitectsDaughter-Regular.ttf", "Architects Daughter (hand lettering)"),
    font!("DejaVuSans.ttf", "DejaVu Sans (symbols: \u{b1} \u{bd} \u{3a9})"),
    font!("DejaVuSans-Bold.ttf", "DejaVu Sans Bold"),
    font!("DejaVuSerif.ttf", "DejaVu Serif"),
    font!("DejaVuSerif-Bold.ttf", "DejaVu Serif Bold"),
    font!("DejaVuSansMono.ttf", "DejaVu Sans Mono"),
    font!("NotoSans-Regular.ttf", "Noto Sans"),
    font!("NotoSans-Bold.ttf", "Noto Sans Bold"),
    font!("NotoSans-Italic.ttf", "Noto Sans Italic"),
    font!("NotoSans-BoldItalic.ttf", "Noto Sans Bold Italic"),
];

impl BundledFont {
    /// The font table key: the lower-case file stem.
    pub fn stem(&self) -> String {
        self.file.trim_end_matches(".ttf").to_ascii_lowercase()
    }
}

/// The built-in font listed under `stem`.
pub fn by_stem(stem: &str) -> Option<&'static BundledFont> {
    BUNDLED.iter().find(|f| f.stem() == stem)
}

/// The built-in stand-in for a common font a drawing names but this computer lacks (keys as
/// [`crate::ttf`] normalises them: lower case, no extension).
pub fn alias(key: &str) -> Option<&'static str> {
    let k: String = key.chars().filter(|c| !c.is_whitespace() && *c != '-' && *c != '_').flat_map(char::to_lowercase).collect();
    Some(match k.as_str() {
        "arial" | "arialregular" | "helvetica" | "arimo" | "swiss" | "liberationsans" => "liberationsans-regular",
        "arialbd" | "arialbold" | "helveticabold" => "liberationsans-bold",
        "ariali" | "arialitalic" | "helveticaoblique" => "liberationsans-italic",
        "arialbi" | "arialbolditalic" => "liberationsans-bolditalic",
        "times" | "timesnewroman" | "timesroman" | "timesnewromanregular" | "tinos" | "liberationserif" => "liberationserif-regular",
        "timesbd" | "timesnewromanbold" => "liberationserif-bold",
        "cour" | "courier" | "couriernew" | "cousine" | "liberationmono" => "liberationmono-regular",
        "courbd" | "couriernewbold" => "liberationmono-bold",
        "couri" | "couriernewitalic" => "liberationmono-italic",
        "courbi" | "couriernewbolditalic" => "liberationmono-bolditalic",
        "timesi" | "timesnewromanitalic" => "liberationserif-italic",
        "timesbi" | "timesnewromanbolditalic" => "liberationserif-bolditalic",
        "calibri" | "calibriregular" => "carlito-regular",
        "calibrib" | "calibribold" => "carlito-bold",
        "calibrii" | "calibriitalic" => "carlito-italic",
        "calibriz" | "calibribolditalic" => "carlito-bolditalic",
        "cambria" | "cambriaregular" => "caladea-regular",
        "cambriab" | "cambriabold" => "caladea-bold",
        "cambriai" | "cambriaitalic" => "caladea-italic",
        "cambriaz" | "cambriabolditalic" => "caladea-bolditalic",
        "arialn" | "arialnarrow" | "arialnarrowregular" => "ptsansnarrow-regular",
        "arialnb" | "arialnarrowbold" => "ptsansnarrow-bold",
        "verdana" | "tahoma" | "dejavusans" => "dejavusans",
        "verdanab" | "tahomabd" => "dejavusans-bold",
        _ => return None,
    })
}

/// Whether a font file name is a bold and/or italic face, by its name: `LiberationSans-BoldItalic.ttf`,
/// `arialbd.ttf`, `timesbi.ttf`.
pub fn font_style(font: &str) -> (bool, bool) {
    let (_, bold, italic) = split_style(font);
    (bold, italic)
}

/// Windows short names whose bold/italic files add `bd`/`i`/`bi`.
const SHORT: [&str; 4] = ["arial", "times", "cour", "georgia"];
// (Calibri and Cambria use b/i/z; their names are handled by [`alias`].)

/// A font file name's family part and whether it names a bold / italic face.
fn split_style(font: &str) -> (String, bool, bool) {
    let stem = font.trim();
    let stem = std::path::Path::new(stem).file_stem().map_or_else(|| stem.to_string(), |s| s.to_string_lossy().to_string());
    let lower = stem.to_ascii_lowercase();
    for (suffix, b, i) in [
        ("-bolditalic", true, true),
        ("-boldoblique", true, true),
        ("-bold", true, false),
        ("-italic", false, true),
        ("-oblique", false, true),
        ("-regular", false, false),
    ] {
        if lower.ends_with(suffix) {
            return (stem[..stem.len() - suffix.len()].to_string(), b, i);
        }
    }
    for base in SHORT {
        for (suffix, b, i) in [("bi", true, true), ("bd", true, false), ("i", false, true), ("", false, false)] {
            if lower == format!("{base}{suffix}") {
                return (stem[..base.len()].to_string(), b, i);
            }
        }
    }
    (stem, false, false)
}

/// The file name of `font`'s bold / italic / regular face as asked, if CADCraft can draw it (an
/// installed font, a built-in one, or a common font's built-in twin). `None` for a font with no
/// such face (stroke fonts, SHX files, families without that face).
pub fn variant(font: &str, bold: bool, italic: bool) -> Option<String> {
    let (base, ..) = split_style(font);
    if base.is_empty() || base.eq_ignore_ascii_case(crate::BUILTIN_FONT) || font.to_ascii_lowercase().ends_with(".shx") {
        return None;
    }
    let ext = std::path::Path::new(font.trim()).extension().map_or_else(|| "ttf".to_string(), |e| e.to_string_lossy().to_string());
    let hyphen = match (bold, italic) {
        (true, true) => "BoldItalic",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (false, false) => "Regular",
    };
    let mut candidates = vec![format!("{base}-{hyphen}.{ext}")];
    // DejaVu-style names: italics are "Oblique".
    if italic {
        candidates.push(format!("{base}-{}.{ext}", if bold { "BoldOblique" } else { "Oblique" }));
    }
    if SHORT.iter().any(|s| s.eq_ignore_ascii_case(&base)) {
        let short = match (bold, italic) {
            (true, true) => "bi",
            (true, false) => "bd",
            (false, true) => "i",
            (false, false) => "",
        };
        candidates.insert(0, format!("{base}{short}.{ext}"));
    }
    if !bold && !italic {
        candidates.push(format!("{base}.{ext}"));
    }
    // Only real files: a built-in one, an installed one, or a common font's built-in twin (font
    // lookup itself also accepts near names, like `DejaVuSans-Regular` for `DejaVuSans.ttf`).
    let installed = crate::ttf::installed();
    let real = |c: &str| {
        let stem = c.rsplit_once('.').map_or(c, |(s, _)| s).to_ascii_lowercase();
        by_stem(&stem).is_some() || installed.iter().any(|f| f.name.eq_ignore_ascii_case(c)) || alias(&stem).is_some()
    };
    candidates.into_iter().find(|c| real(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_font_parses_and_has_latin_letters() {
        for f in BUNDLED {
            let faces = crate::ttf::faces(&std::sync::Arc::new(f.bytes.to_vec()));
            let face = faces.first().unwrap_or_else(|| panic!("{} does not parse", f.file));
            assert!(face.has_glyph('A') && face.has_glyph('°') && face.has_glyph('\''), "{}", f.file);
        }
        assert!(BUNDLED.iter().all(|f| alias(&f.stem()).is_none_or(|a| by_stem(a).is_some())));
    }

    #[test]
    fn bold_and_italic_faces_are_found_by_name() {
        assert_eq!(font_style("LiberationSans-BoldItalic.ttf"), (true, true));
        assert_eq!(font_style("arialbd.ttf"), (true, false));
        assert_eq!(font_style("ariali.ttf"), (false, true));
        assert_eq!(font_style("arial.ttf"), (false, false));
        assert_eq!(variant("LiberationSans-Regular.ttf", true, false).as_deref(), Some("LiberationSans-Bold.ttf"));
        assert_eq!(variant("LiberationSans-Bold.ttf", true, true).as_deref(), Some("LiberationSans-BoldItalic.ttf"));
        assert_eq!(variant("LiberationSans-BoldItalic.ttf", false, false).as_deref(), Some("LiberationSans-Regular.ttf"));
        assert_eq!(variant("arial.ttf", true, false).as_deref(), Some("arialbd.ttf"), "Arial or its twin");
        assert_eq!(variant("DejaVuSans.ttf", true, false).as_deref(), Some("DejaVuSans-Bold.ttf"));
        assert_eq!(variant("DejaVuSans-Bold.ttf", false, false).as_deref(), Some("DejaVuSans.ttf"));
        assert_eq!(variant("Carlito-Regular.ttf", true, true).as_deref(), Some("Carlito-BoldItalic.ttf"));
        assert_eq!(variant("txt.shx", true, false), None);
        assert_eq!(variant(crate::BUILTIN_FONT, false, true), None);
    }

    #[test]
    fn common_fonts_map_to_their_metric_twins() {
        assert_eq!(alias("arial"), Some("liberationsans-regular"));
        assert_eq!(alias("Times New Roman"), Some("liberationserif-regular"));
        assert_eq!(alias("courbd"), Some("liberationmono-bold"));
        assert_eq!(alias("romans"), None);
        assert_eq!(alias("calibri"), Some("carlito-regular"));
        assert_eq!(alias("CAMBRIAZ"), Some("caladea-bolditalic"));
        for a in [
            "arial", "arialbd", "ariali", "arialbi", "times", "timesbd", "timesi", "timesbi", "cour", "courbd", "couri", "courbi", "calibri",
            "calibrib", "calibrii", "calibriz", "cambria", "cambriab", "cambriai", "cambriaz", "arialn", "arialnb", "verdana", "verdanab",
        ] {
            assert!(alias(a).and_then(by_stem).is_some(), "{a}");
        }
    }
}
