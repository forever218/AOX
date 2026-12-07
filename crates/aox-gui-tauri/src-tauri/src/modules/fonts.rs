use std::collections::BTreeMap;
use std::sync::Mutex;

use font_kit::family_name::FamilyName;
use font_kit::properties::Properties;
use font_kit::source::SystemSource;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct FontFamilyView {
    pub family: String,
    pub display: String,
    pub monospaced: bool,
}

const SYMBOL_ONLY: &[&str] = &[
    "bookshelf symbol 7",
    "holo mdl2 assets",
    "hololens mdl2 assets",
    "marlett",
    "ms reference specialty",
    "mt extra",
    "segoe fluent icons",
    "segoe mdl2 assets",
    "segoe ui emoji",
    "segoe ui symbol",
    "symbol",
    "webdings",
    "wingdings",
    "wingdings 2",
    "wingdings 3",
];

#[tauri::command(async, rename_all = "snake_case")]
pub fn list_system_fonts(refresh: Option<bool>) -> Result<Vec<FontFamilyView>, String> {
    static CACHE: Mutex<Option<Vec<FontFamilyView>>> = Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .map_err(|_| "font cache is unavailable".to_string())?;
    if refresh == Some(true) {
        *cache = None;
    }
    if let Some(families) = cache.as_ref() {
        return Ok(families.clone());
    }
    let families = collect_font_families()?;
    *cache = Some(families.clone());
    Ok(families)
}

fn collect_font_families() -> Result<Vec<FontFamilyView>, String> {
    let source = SystemSource::new();
    let names = source
        .all_families()
        .map_err(|error| format!("system font collection: {error}"))?;
    let mut families = BTreeMap::<String, FontFamilyView>::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let key = name.to_lowercase();
        if SYMBOL_ONLY.contains(&key.as_str()) || families.contains_key(&key) {
            continue;
        }
        let Some(font) = source
            .select_best_match(&[FamilyName::Title(name.to_string())], &Properties::new())
            .ok()
            .and_then(|handle| handle.load().ok())
        else {
            continue;
        };
        if font.glyph_for_char('A').is_none() || font.glyph_for_char('0').is_none() {
            continue;
        }
        families.insert(
            key,
            FontFamilyView {
                family: name.to_string(),
                display: name.to_string(),
                monospaced: font.is_monospace(),
            },
        );
    }
    Ok(families.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::collect_font_families;

    #[test]
    fn enumerates_unique_usable_families() {
        let families = collect_font_families().expect("system font collection");
        assert!(!families.is_empty());
        let mut keys = std::collections::HashSet::new();
        for family in &families {
            assert!(!family.family.trim().is_empty());
            assert!(!family.display.trim().is_empty());
            assert!(keys.insert(family.family.to_lowercase()));
        }
    }
}
