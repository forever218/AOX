//! Renderer gestures that only move kernel-owned transient state.

use crate::composer::SubmitPriority;
use crate::list::ListId;
use crate::overlay::{OverlayId, OverlayKind};
use crate::picker::PickerId;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ViewAction {
    OpenOverlay {
        id: OverlayId,
        kind: OverlayKind,
    },
    CloseOverlay(OverlayId),
    CloseTopOverlay,
    SyncList {
        list: ListId,
        len: usize,
    },
    MoveSelection {
        list: ListId,
        delta: isize,
    },
    MoveSelectionWrapping {
        list: ListId,
        delta: isize,
    },
    PageSelection {
        list: ListId,
        delta: isize,
        page: usize,
    },
    Select {
        list: ListId,
        index: usize,
    },
    SelectFirst {
        list: ListId,
    },
    SelectLast {
        list: ListId,
    },
    SyncPicker {
        picker: PickerId,
        total: usize,
        visible: Vec<usize>,
    },
    SetPickerQuery {
        picker: PickerId,
        query: String,
    },
    MovePicker {
        picker: PickerId,
        delta: isize,
    },
    SelectPicker {
        picker: PickerId,
        index: usize,
    },
    SetComposerText(String),
    SetPriority(SubmitPriority),
}
