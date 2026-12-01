//! Render-time hit regions. Regions are rebuilt on every draw, so a click is
//! resolved against exactly what the user saw.

use ratatui::layout::Rect;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HitAction {
    OpenModelPicker,
    PickModel(usize),
    PickProvider(usize),
    PickSession(usize),
    Send,
    Stop,
    OpenSettings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HitRegion {
    pub rect: Rect,
    pub action: HitAction,
}

#[must_use]
pub fn hit_at(regions: &[HitRegion], column: u16, row: u16) -> Option<HitAction> {
    regions
        .iter()
        .rev()
        .find(|region| {
            let rect = region.rect;
            column >= rect.x
                && column < rect.x.saturating_add(rect.width)
                && row >= rect.y
                && row < rect.y.saturating_add(rect.height)
        })
        .map(|region| region.action.clone())
}
