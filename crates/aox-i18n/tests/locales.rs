use aox_i18n::{I18n, Locale};

#[test]
fn locales_load_and_format() {
    let en = I18n::new(Locale::EnUs).unwrap();
    assert_eq!(en.text("app-name"), "AOX");
    assert_eq!(en.text("status-idle"), "Idle");
    let zh = I18n::new(Locale::ZhCn).unwrap();
    assert_eq!(zh.text("app-name"), "AOX");
    assert_ne!(zh.text("status-idle"), en.text("status-idle"));
    assert!(!zh.text("status-idle").is_empty());
}

#[test]
fn locale_parses_aliases() {
    assert_eq!(Locale::parse("zh-CN"), Locale::ZhCn);
    assert_eq!(Locale::parse("zh"), Locale::ZhCn);
    assert_eq!(Locale::parse("en-US"), Locale::EnUs);
}

#[test]
fn locale_formats_arguments() {
    let en = I18n::new(Locale::EnUs).unwrap();
    assert_eq!(en.text_args("queued-label", &[("count", "3")]), "Queued: 3");
    let zh = I18n::new(Locale::ZhCn).unwrap();
    assert!(zh
        .text_args("queued-label", &[("count", "3")])
        .contains('3'));
}

#[test]
fn locale_keys_are_in_parity() {
    I18n::validate_parity().unwrap();
    let zh = I18n::new(Locale::ZhCn).unwrap();
    let policy = zh.text_args(
        "diagnostics-policy-value",
        &[("rules", "3"), ("source", "test")],
    );
    assert!(!policy.contains("rules"), "{policy}");
}

#[test]
fn every_error_message_key_is_localized() {
    let en = I18n::new(Locale::EnUs).unwrap();
    let zh = I18n::new(Locale::ZhCn).unwrap();
    for key in aox_types::MessageKey::ALL {
        let id = key.as_str();
        assert_eq!(en.text(id), key.english(), "{id}");
        let chinese = zh.text(id);
        assert_ne!(chinese, id, "{id}");
        assert!(!chinese.is_empty(), "{id}");
    }
}

#[test]
fn error_reference_lists_every_code_and_key() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for relative in ["docs/errors.md", "docs/zh-CN/errors.md"] {
        let text = std::fs::read_to_string(root.join(relative)).unwrap();
        for code in aox_types::ErrorCode::ALL {
            let row = format!(
                "| `{}` | `{}` |",
                code.as_str(),
                code.message_key().as_str()
            );
            assert!(
                text.contains(&row),
                "{} missing from {relative}",
                code.as_str()
            );
        }
    }
}

#[test]
fn pseudo_locale_exposes_hardcoded_widths() {
    let pseudo = I18n::new(Locale::Pseudo).unwrap();
    assert_eq!(pseudo.text("app-name"), ">>AOX<<");
    assert_eq!(pseudo.text("missing-key"), "missing-key");
    assert_eq!(Locale::parse("pseudo"), Locale::Pseudo);
    assert_eq!(Locale::parse("en-XA"), Locale::Pseudo);
}
