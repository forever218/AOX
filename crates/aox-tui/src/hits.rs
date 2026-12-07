//! Render-time hit regions. Regions are committed per frame; the version only
//! advances when the committed layout changes, so a click during streaming is
//! valid while a click after scrolling, resizing, or opening an overlay is
//! dropped.

use ratatui::layout::Rect;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HitAction {
    OpenModelPicker,
    PickModel(usize),
    PickProvider(usize),
    PickSession(usize),
    PickTask(usize),
    ChooseApproval(usize),
    SelectQuestionOption(usize),
    ToggleToolCard(aox_api::ToolCallId),
    Send,
    Stop,
    OpenSettings,
    SelectActivityTab(usize),
    SelectExtensionTab(usize),
    PickNotice(usize),
    OpenNotifications,
    ConfirmAccept,
    ConfirmCancel,
    OpenErrorDetails,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HitRegion {
    pub rect: Rect,
    pub action: HitAction,
}

#[derive(Clone, Debug, Default)]
pub struct HitMap {
    version: u64,
    regions: Vec<HitRegion>,
    staged: Vec<HitRegion>,
}

impl HitMap {
    pub fn begin_frame(&mut self) {
        self.staged.clear();
    }

    pub fn push(&mut self, region: HitRegion) {
        if region.rect.width > 0 && region.rect.height > 0 {
            self.staged.push(region);
        }
    }

    /// Commits the frame's regions. The version advances only when the drawn
    /// hit layout differs from the previous frame.
    pub fn end_frame(&mut self) {
        if self.staged != self.regions {
            self.version = self.version.wrapping_add(1);
            std::mem::swap(&mut self.regions, &mut self.staged);
            self.staged.clear();
        }
    }

    #[must_use]
    pub fn version(&self) -> u64 {
        self.version
    }

    #[must_use]
    pub fn regions(&self) -> &[HitRegion] {
        &self.regions
    }

    #[must_use]
    pub fn hit_at(&self, column: u16, row: u16) -> Option<HitAction> {
        self.regions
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(x: u16, y: u16, action: HitAction) -> HitRegion {
        HitRegion {
            rect: Rect::new(x, y, 10, 1),
            action,
        }
    }

    #[test]
    fn the_topmost_region_wins() {
        let mut map = HitMap::default();
        map.begin_frame();
        map.push(region(0, 0, HitAction::OpenSettings));
        map.push(region(0, 0, HitAction::Send));
        map.end_frame();
        assert_eq!(map.hit_at(2, 0), Some(HitAction::Send));
        assert_eq!(map.hit_at(20, 0), None);
    }

    #[test]
    fn the_version_only_advances_when_the_layout_changes() {
        let mut map = HitMap::default();
        for _ in 0..3 {
            map.begin_frame();
            map.push(region(0, 0, HitAction::Send));
            map.end_frame();
        }
        assert_eq!(map.version(), 1);
        map.begin_frame();
        map.push(region(5, 0, HitAction::Send));
        map.end_frame();
        assert_eq!(map.version(), 2);
        map.begin_frame();
        map.end_frame();
        assert_eq!(map.version(), 3);
        assert!(map.regions().is_empty());
    }
}
