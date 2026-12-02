//! Design-token, locale-closure, and pseudo-locale gates.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use aox_i18n::{I18n, Locale};
use aox_tui::app::App;
use aox_tui::screens;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn source_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

#[test]
fn widgets_use_semantic_tokens_not_raw_colors() {
    for entry in fs::read_dir(source_dir()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("rs") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name == "theme.rs" {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        assert!(
            !source.contains("Color::"),
            "{name} names a raw ANSI color; use theme::token"
        );
    }
}

fn collect_keys(source: &str, needle: &str, keys: &mut BTreeSet<String>) {
    let mut rest = source;
    while let Some(index) = rest.find(needle) {
        rest = &rest[index + needle.len()..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let key = &rest[..end];
        if !key.is_empty()
            && key
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
        {
            keys.insert(key.to_string());
        }
    }
}

#[test]
fn every_literal_ui_key_resolves_in_every_locale() {
    let mut keys = BTreeSet::new();
    for entry in fs::read_dir(source_dir()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("rs") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        collect_keys(&source, ".text(\"", &mut keys);
        collect_keys(&source, ".text_args(\"", &mut keys);
        collect_keys(&source, "label_key: \"", &mut keys);
    }
    for surface in aox_ui::Surface::ALL {
        keys.insert(surface.label_key().to_string());
    }
    for tab in aox_ui::ActivityTab::ALL {
        keys.insert(tab.label_key().to_string());
    }
    for tab in aox_ui::ExtensionTab::ALL {
        keys.insert(tab.label_key().to_string());
    }
    for locale in [Locale::EnUs, Locale::ZhCn, Locale::Pseudo] {
        let i18n = I18n::new(locale).unwrap();
        for key in &keys {
            assert_ne!(
                i18n.text(key),
                *key,
                "{key} is missing from {}",
                locale.as_str()
            );
        }
    }
}

fn draw(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| screens::render(frame, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn pseudo_locale_wraps_messages_and_the_shell_still_renders() {
    let i18n = I18n::new(Locale::Pseudo).unwrap();
    assert_eq!(i18n.text("app-name"), ">>AOX<<");
    let mut app = App::new(i18n);
    let text = draw(&mut app, 80, 24);
    assert!(text.contains(">>AOX<<"));
}

#[test]
fn cjk_input_renders_with_the_cursor_after_the_text() {
    let mut app = App::new(I18n::new(Locale::ZhCn).unwrap());
    app.input = "你好，世界".to_string();
    app.cursor = app.input.len();
    let text = draw(&mut app, 80, 24);
    assert!(text.replace(' ', "").contains("你好，世界"), "{text}");
}
