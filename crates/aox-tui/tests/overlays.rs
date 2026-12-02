//! Guards for the single overlay order.

#[test]
fn overlay_presence_is_not_stored_in_boolean_fields() {
    let source = include_str!("../src/app.rs");
    for field in [
        "help_open",
        "settings_open",
        "diagnostics_open",
        "tasks_open",
        "jobs_open",
        "schedule_open",
        "queue_open",
        "plugins_open",
        "mcp_open",
        "discover_open",
        "providers_open",
        "error_details",
    ] {
        assert!(
            !source.contains(&format!("pub {field}: bool")),
            "{field} returned as an overlay boolean field"
        );
    }
}

#[test]
fn render_and_input_share_the_stack_top() {
    let app = include_str!("../src/app.rs");
    let screens = include_str!("../src/screens.rs");
    assert!(app.contains("self.active_surface()"));
    assert!(screens.contains("match app.active_surface()"));
    assert!(app.contains("fn sync_surfaces"));
}
