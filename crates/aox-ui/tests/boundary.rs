//! The kernel must stay renderer-free: no terminal or GUI toolkit may leak
//! into shared state or snapshot types.

#[test]
fn the_kernel_manifest_has_no_renderer_dependencies() {
    let manifest = include_str!("../Cargo.toml");
    for banned in ["ratatui", "crossterm", "eframe", "egui"] {
        assert!(
            !manifest.contains(banned),
            "aox-ui must not depend on {banned}"
        );
    }
}

#[test]
fn public_kernel_types_stay_renderer_free() {
    // Compile-time guard: these types must be constructible without any
    // renderer object.
    let stack = aox_ui::OverlayStack::new();
    let list = aox_ui::ListModel::new(2);
    let picker = aox_ui::PickerModel::new(2);
    let composer = aox_ui::ComposerState::default();
    let preferences = aox_ui::UiPreferences::default();
    assert!(stack.is_empty());
    assert_eq!(list.len(), 2);
    assert_eq!(picker.total(), 2);
    assert!(composer.is_empty());
    assert!(preferences.mouse_capture);
}
