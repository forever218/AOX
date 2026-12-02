//! Renderer parity: the TUI and the headless adapter compose the same kernel
//! state into the same `SurfaceView`.

use aox_i18n::{I18n, Locale};
use aox_tui::app::App;
use aox_ui::{
    FocusRole, FocusScope, FocusScopeKind, FocusTarget, HeadlessSurface, Surface, SurfaceView,
};

fn shell() -> FocusScope {
    FocusScope::new("shell", FocusScopeKind::Shell)
        .with_targets(vec![
            FocusTarget::new("shell.composer", FocusRole::Editor).with_order(0),
            FocusTarget::new("shell.context.model", FocusRole::Chip).with_order(1),
            FocusTarget::new("shell.context.send", FocusRole::Button).with_order(2),
        ])
        .with_initial("shell.composer")
}

fn assert_parity(app: &App, headless: &HeadlessSurface) {
    let view = headless.view(0, false, false);
    assert_eq!(app.surface_view(), view);
    let json = serde_json::to_string(&view).unwrap();
    let restored: SurfaceView = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, view);
}

#[test]
fn tui_and_headless_views_agree_on_open_and_close() {
    let mut app = App::new(I18n::new(Locale::EnUs).unwrap());
    app.sync_surfaces();
    let mut headless = HeadlessSurface::new(shell());
    assert_parity(&app, &headless);

    app.open_surface(Surface::Settings);
    headless.open(Surface::Settings);
    assert_parity(&app, &headless);

    app.open_surface(Surface::Activity);
    headless.open(Surface::Activity);
    assert_parity(&app, &headless);

    app.close_surface(Surface::Activity);
    headless.close(Surface::Activity);
    assert_parity(&app, &headless);

    app.close_surface(Surface::Settings);
    headless.close(Surface::Settings);
    assert_parity(&app, &headless);
    assert_eq!(
        app.surface_view().focused.as_ref().map(|id| id.as_str()),
        Some("shell.composer")
    );
}
