//! TEXTFORMAT: bold, italic and underline for text, mtext, attribute definitions, line labels and
//! survey point labels.
//!
//! Bold and italic switch the text to that face of its font (`arial.ttf` → `arialbd.ttf`,
//! `LiberationSans-Regular.ttf` → `LiberationSans-Bold.ttf`) through a text style for it. A font
//! without that face (the stroke font, SHX fonts) changes to Liberation Sans, which has all four.
//! Underline is the text's own underline code: `%%u` in single-line text and attributes, `\L…\l`
//! in mtext, so it plots and round-trips through DXF/DWG.

use cadcraft_doc::{Drawing, EntityKind, Handle};
use cadcraft_fonts::bundled::{font_style, variant};
use serde_json::{Value, json};

use super::linelabel::{is_labelled, style_named_for_font};
use super::{CommandSpec, bad};
use crate::{Result, Session};

pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec::new("textformat", "Bold, Italic, Underline", run).alias(&["bold", "italic", "underline"]).params(
        "{handles?: [hex] (text, mtext, attribute definitions, line labels, survey points; default the selection), bold?: bool, italic?: bool, \
         underline?: bool} → {changed}: bold/italic use that face of the text's font (Liberation Sans when the font has none); underline \
         is the text's underline code",
    )]
}

/// The font a text style draws with.
fn font_of(d: &Drawing, style: &str) -> String {
    d.text_style(style).map_or_else(|| style.to_string(), |t| t.font.clone())
}

/// Whether a text value (single-line text or an attribute) is underlined: it starts with `%%u`.
pub fn text_underlined(v: &str) -> bool {
    v.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("%%u"))
}

/// Whether mtext contents are underlined: they start with `\L`.
pub fn mtext_underlined(v: &str) -> bool {
    v.starts_with("\\L")
}

/// Whether the text style draws bold / italic, by its font's name.
pub fn style_is(d: &Drawing, style: &str) -> (bool, bool) {
    font_style(&font_of(d, style))
}

/// Whether object `h` (text, mtext, attribute definition, label or survey point) is [bold,
/// italic, underlined] — for labels, all of their visible text; `None` for other objects.
pub fn state(d: &Drawing, h: Handle) -> Option<[bool; 3]> {
    let one = |style: &str, underlined: bool| {
        let (b, i) = style_is(d, style);
        [b, i, underlined]
    };
    match &d.entity(h)?.kind {
        EntityKind::Text(t) => Some(one(&t.style, text_underlined(&t.value))),
        EntityKind::MText(t) => Some(one(&t.style, mtext_underlined(&t.contents))),
        EntityKind::AttDef(a) => Some(one(&a.text.style, text_underlined(&a.text.value))),
        EntityKind::Insert(i) if is_labelled(i) => {
            let all: Vec<[bool; 3]> = i.attribs.iter().filter(|a| !a.invisible).map(|a| one(&a.text.style, text_underlined(&a.text.value))).collect();
            Some(std::array::from_fn(|k| !all.is_empty() && all.iter().all(|s| s[k])))
        }
        _ => None,
    }
}

/// Rewrite the inline `\f`/`\F` (font) and `\H` (height) codes of mtext contents: `code` gets
/// the code letter and its body (between the letter and `;`) and returns the replacement code
/// (without the backslash and `;`), or `None` to drop it. Escaped backslashes (`\\`) and other
/// codes are kept as they are.
fn rewrite_codes(contents: &str, mut code: impl FnMut(char, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(contents.len());
    let mut it = contents.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.peek().copied() {
            Some(k @ ('f' | 'F' | 'H')) => {
                it.next();
                let body: String = it.by_ref().take_while(|&c| c != ';').collect();
                if let Some(r) = code(k, &body) {
                    out.push('\\');
                    out.push_str(&r);
                    out.push(';');
                }
            }
            Some(n) => {
                it.next();
                out.push('\\');
                out.push(n);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Inline font codes made bold / italic as asked (`\fArial|b0|i0;` → `\fArial|b1|i0;`); SHX font
/// codes (`\F`), which have no bold or italic, are dropped so the style's font shows.
pub fn mtext_set_font_flags(contents: &str, bold: Option<bool>, italic: Option<bool>) -> String {
    rewrite_codes(contents, |k, body| match k {
        'f' => {
            let mut parts: Vec<String> = body.split('|').map(str::to_string).collect();
            for (flag, v) in [('b', bold), ('i', italic)] {
                let Some(v) = v else { continue };
                let new = format!("{flag}{}", u8::from(v));
                match parts.iter_mut().skip(1).find(|p| p.starts_with(flag)) {
                    Some(p) => *p = new,
                    None => parts.push(new),
                }
            }
            Some(format!("f{}", parts.join("|")))
        }
        'F' if bold.is_some() || italic.is_some() => None,
        _ => Some(format!("{k}{body}")),
    })
}

/// Mtext contents without inline font codes, so the text style's font shows.
pub fn mtext_strip_fonts(contents: &str) -> String {
    rewrite_codes(contents, |k, body| (k == 'H').then(|| format!("H{body}")))
}

/// Mtext contents without fixed inline heights (`\H0.12;`), so the text height applies;
/// relative ones (`\H2x;`) stay.
pub fn mtext_strip_fixed_heights(contents: &str) -> String {
    rewrite_codes(contents, |k, body| (k != 'H' || body.ends_with(['x', 'X'])).then(|| format!("{k}{body}")))
}

fn set_text_underline(v: &str, on: bool) -> String {
    let plain = v.replace("%%u", "").replace("%%U", "");
    if on { format!("%%u{plain}") } else { plain }
}

fn set_mtext_underline(v: &str, on: bool) -> String {
    let plain = v.replace("\\L", "").replace("\\l", "");
    if on { format!("\\L{plain}\\l") } else { plain }
}

/// The style for `style`'s font in the face asked, made or reused.
fn styled(s: &mut Session, style: &str, bold: Option<bool>, italic: Option<bool>) -> Result<Option<String>> {
    if bold.is_none() && italic.is_none() {
        return Ok(None);
    }
    let font = font_of(s.doc()?, style);
    let (b0, i0) = font_style(&font);
    let (b, i) = (bold.unwrap_or(b0), italic.unwrap_or(i0));
    if (b, i) == (b0, i0) {
        return Ok(None);
    }
    let face = variant(&font, b, i).or_else(|| variant("LiberationSans-Regular.ttf", b, i)).ok_or_else(|| bad("textformat", "no font face for that"))?;
    Ok(Some(style_named_for_font(s, &face, "FONT")?))
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let flag = |k: &str| p.get(k).and_then(Value::as_bool);
    let (bold, italic, underline) = (flag("bold"), flag("italic"), flag("underline"));
    if bold.is_none() && italic.is_none() && underline.is_none() {
        return Err(bad("textformat", "give `bold`, `italic` or `underline` (true or false)"));
    }
    let handles: Vec<Handle> = match p.get("handles").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| v.as_str().and_then(Handle::parse_hex)).collect(),
        None => s.selection(),
    };
    // Each target's text styles (one per visible attribute for block references).
    let mut targets: Vec<(Handle, Vec<String>)> = Vec::new();
    {
        let d = s.doc()?;
        for h in handles {
            let styles = match d.entity(h).map(|e| &e.kind) {
                Some(EntityKind::Text(t)) => vec![t.style.clone()],
                Some(EntityKind::MText(t)) => vec![t.style.clone()],
                Some(EntityKind::AttDef(a)) => vec![a.text.style.clone()],
                Some(EntityKind::Insert(i)) if is_labelled(i) => i.attribs.iter().map(|a| a.text.style.clone()).collect(),
                _ => continue,
            };
            targets.push((h, styles));
        }
    }
    let mut plans: Vec<(Handle, Vec<Option<String>>)> = Vec::new();
    for (h, styles) in targets {
        let mut new = Vec::new();
        for st in styles {
            new.push(styled(s, &st, bold, italic)?);
        }
        plans.push((h, new));
    }
    let d = s.doc_mut()?;
    let n = plans.len();
    for (h, styles) in plans {
        let first = styles.first().cloned().flatten();
        d.modify_entity(h, |e| match &mut e.kind {
            EntityKind::Text(t) => {
                if let Some(st) = first {
                    t.style = st;
                }
                if let Some(u) = underline {
                    t.value = set_text_underline(&t.value, u);
                }
            }
            EntityKind::AttDef(a) => {
                if let Some(st) = first {
                    a.text.style = st;
                }
                if let Some(u) = underline {
                    a.text.value = set_text_underline(&a.text.value, u);
                }
            }
            EntityKind::MText(t) => {
                if let Some(st) = first {
                    t.style = st;
                }
                // Inline font codes (common in imported drawings) override the style.
                if bold.is_some() || italic.is_some() {
                    t.contents = mtext_set_font_flags(&t.contents, bold, italic);
                }
                if let Some(u) = underline {
                    t.contents = set_mtext_underline(&t.contents, u);
                }
            }
            EntityKind::Insert(i) => {
                for (a, st) in i.attribs.iter_mut().zip(&styles) {
                    if let Some(st) = st {
                        a.text.style = st.clone();
                    }
                    if let Some(u) = underline
                        && !a.invisible
                    {
                        a.text.value = set_text_underline(&a.text.value, u);
                    }
                }
            }
            _ => {}
        })?;
    }
    Ok(json!({ "changed": n }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underline_codes() {
        assert_eq!(set_text_underline("LOT 1", true), "%%uLOT 1");
        assert_eq!(set_text_underline("%%uLOT 1", true), "%%uLOT 1");
        assert_eq!(set_text_underline("%%uLOT %%U1", false), "LOT 1");
        assert_eq!(set_mtext_underline("LOT 1", true), "\\LLOT 1\\l");
        assert_eq!(set_mtext_underline("\\LLOT 1\\l", false), "LOT 1");
        assert!(text_underlined("%%Uabc") && mtext_underlined("\\Labc\\l"));
    }

    #[test]
    fn inline_mtext_codes() {
        let imported = "{\\fArial|b0|i0|c0|p34;\\H0.12;LOT 1}\\P{\\H2x;\\Ftxt.shx;BLOCK A} C:\\\\H1;";
        assert_eq!(
            mtext_set_font_flags(imported, Some(true), None),
            "{\\fArial|b1|i0|c0|p34;\\H0.12;LOT 1}\\P{\\H2x;BLOCK A} C:\\\\H1;"
        );
        assert_eq!(mtext_set_font_flags("{\\fCalibri;x}", None, Some(true)), "{\\fCalibri|i1;x}");
        assert_eq!(mtext_strip_fonts(imported), "{\\H0.12;LOT 1}\\P{\\H2x;BLOCK A} C:\\\\H1;");
        assert_eq!(mtext_strip_fixed_heights(imported), "{\\fArial|b0|i0|c0|p34;LOT 1}\\P{\\H2x;\\Ftxt.shx;BLOCK A} C:\\\\H1;");
    }
}
