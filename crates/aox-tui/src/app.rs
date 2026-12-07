use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use aox_api::{
    AbortReason, AgentStatus, ApprovalId, ApprovalOutcome, ApprovalView, ContentBlock, CoreEvent,
    CoreHandle, DeliverableView, DiagnosticsView, GoalView, LifecycleEntry, MarketPluginView,
    McpServerView, Message, MessageRole, ModelSelection, Notice, PermissionMode, PluginView,
    ProjectionSnapshot, PrunePreview, QuestionOutcome, QuestionView, QueueEntry, QueueView,
    RecoveryReport, SelectionScope, SessionId, SessionSummary, StreamDelta, SubagentTaskStatus,
    SubagentTaskView, TokenUsage, ToolCallId, ToolCardView, TurnEndReason, UserAnswer,
    UserAnswerBatch, WorkspaceChangesSummary,
};
use aox_i18n::I18n;
use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation;

pub const DEFAULT_APPROVAL_ARM_MS: u64 = 750;

use crate::commands::{Builtin, CommandRegistry, McpPromptCommand, Panel, ParsedCommand};
use crate::hits::{HitAction, HitMap, HitRegion};
use crate::input::{self, Pasted};
use crate::keybindings::{Context as KeyContext, KeyBindings, Resolved};
use crate::keymap::{map_key_with_question_mode, Action};
use crate::model_picker::ModelPicker;
use crate::mouse::Selection;
use crate::theme::Theme;
use aox_ui::{
    focus::{
        scope_for_overlay, FocusId, FocusManager, FocusRole, FocusScope, FocusScopeKind,
        FocusTarget,
    },
    ActivityTab, ConfirmModel, ExtensionTab, NoticeCenter, NoticeLevel, OverlayStack, Surface,
    UiController, UiIntent,
};

/// The transcript rows drawn in the last frame, with the screen row their
/// first line occupied.
pub struct TranscriptView {
    pub lines: Vec<Line<'static>>,
    pub top_row: u16,
}

pub(crate) struct TranscriptCache {
    pub width: u16,
    pub lines: Vec<Line<'static>>,
    pub tool_card_lines: Vec<(usize, ToolCallId)>,
}

struct MentionFileCache {
    root: String,
    files: Vec<String>,
    refreshed_at: std::time::Instant,
}

const MENTION_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProviderEditKind {
    #[default]
    Credential,
    Provider,
    Model,
}

#[derive(Clone, Debug, Default)]
pub struct PaletteState {
    pub selected: usize,
    pub filter: String,
}

/// A scrollable read-only panel produced by a panel command.
#[derive(Clone, Debug, Default)]
pub struct InfoPanel {
    pub title: String,
    pub lines: Vec<String>,
    pub scroll: usize,
}

impl InfoPanel {
    #[must_use]
    pub fn new(title: impl Into<String>, lines: Vec<String>) -> Self {
        Self {
            title: title.into(),
            lines,
            scroll: 0,
        }
    }
}

/// Priority of input submitted through the TUI. Panels execute immediately;
/// `Now` steers the running turn, `Next` queues for the next turn, and `Later`
/// waits until the core is idle with no queued input.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum QueuePriority {
    Now,
    #[default]
    Next,
    Later,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VimMode {
    #[default]
    Insert,
    Normal,
}

#[derive(Clone, Debug, Default)]
pub struct SearchState {
    pub query: String,
    /// Committed transcript line indices with a match.
    pub matches: Vec<usize>,
    pub index: usize,
    /// Keys edit the query until Enter; then `n`/`N` navigate.
    pub editing: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MentionState {
    start: usize,
    cursor: usize,
    pub query: String,
    pub candidates: Vec<String>,
    pub selected: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DirectoryPurpose {
    #[default]
    WorkingDirectory,
    AdditionalRoot,
}

/// A modal browser over directories. `selected == 0` is the parent row;
/// `1..=entries.len()` addresses `entries`.
#[derive(Clone, Debug)]
pub struct DirectoryPicker {
    pub current: PathBuf,
    pub entries: Vec<PathBuf>,
    pub selected: usize,
    pub trust: bool,
    pub purpose: DirectoryPurpose,
}

impl DirectoryPicker {
    #[must_use]
    pub fn new(current: PathBuf, purpose: DirectoryPurpose, trust: bool) -> Self {
        let mut picker = Self {
            current,
            entries: Vec::new(),
            selected: 0,
            trust,
            purpose,
        };
        picker.reload();
        picker
    }

    fn reload(&mut self) {
        self.current = self
            .current
            .canonicalize()
            .unwrap_or_else(|_| self.current.clone());
        let mut entries = std::fs::read_dir(&self.current)
            .map(|read| {
                read.filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        entries.sort_by_key(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });
        self.entries = entries;
        self.selected = 0;
    }

    fn move_to(&mut self, path: PathBuf) {
        self.current = path;
        self.reload();
    }
}

#[derive(Clone, Debug, Default)]
pub struct SessionPicker {
    pub selected: usize,
    pub prune: Option<PrunePreview>,
    pub confirming_prune: bool,
}

pub struct App {
    pub messages: std::sync::Arc<Vec<Message>>,
    pub input: String,
    pub cursor: usize,
    pub history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
    pub status: AgentStatus,
    pub error: Option<Notice>,
    error_from_event: bool,
    pub last_turn_end: Option<TurnEndReason>,
    pub queued_inputs: usize,
    pub usage: TokenUsage,
    pub tool_cards: std::sync::Arc<Vec<ToolCardView>>,
    pub projections: Option<ProjectionSnapshot>,
    pub todos: Vec<aox_api::TodoItem>,
    pub deliverables: Vec<DeliverableView>,
    pub workspace_changes: Vec<WorkspaceChangesSummary>,
    pub commands: CommandRegistry,
    pub recovery: RecoveryReport,
    pub recovery_banner: bool,
    pub pending_approval: Option<ApprovalView>,
    last_approval_id: Option<ApprovalId>,
    pub approval_choice: usize,
    approval_arm_ms: u64,
    approval_armed_at: u64,
    pending_bypass: Option<String>,
    pub pending_question: Option<QuestionView>,
    pub question_index: usize,
    pub question_selected: Vec<BTreeSet<String>>,
    pub question_answers: Vec<Option<UserAnswer>>,
    pub question_custom: Vec<String>,
    pub question_scroll: u16,
    pub question_scroll_max: u16,
    pub goal: Option<GoalView>,
    pub goal_notice: Option<String>,
    pub follow_tail: bool,
    pub scroll_top: usize,
    pub transcript_max_scroll: usize,
    pub stream_text: String,
    pub stream_reasoning: String,
    pub tool_activity: Option<String>,
    pub should_quit: bool,
    pub dirty: bool,
    pub session_root: Option<PathBuf>,
    pub retention_days: u32,
    pub sessions: Vec<SessionSummary>,
    pub picker: Option<SessionPicker>,
    pub picker_filter: String,
    pub switch_to: Option<Option<SessionId>>,
    pub diagnostics: DiagnosticsView,
    /// Live session directory; the origin stays in `diagnostics.workspace`.
    pub working_directory: String,
    pub directory_picker: Option<DirectoryPicker>,
    pub palette: Option<PaletteState>,
    pub settings_selected: usize,
    pub settings_edit: Option<String>,
    pub settings_notice: Option<String>,
    pub settings_view: Option<aox_api::SettingsView>,
    pub jobs: Vec<aox_api::JobView>,
    pub job_selected: usize,
    pub schedules: Vec<aox_api::ScheduleView>,
    pub schedule_selected: usize,
    pub schedule_notice: Option<String>,
    pub schedule_error: Option<String>,
    pub info_panel: Option<InfoPanel>,
    pub later_count: usize,
    later_queue: Vec<Message>,
    pub keybindings: KeyBindings,
    pending_chord: Option<String>,
    pub vim_enabled: bool,
    pub vim_mode: VimMode,
    vim_pending: Option<char>,
    pub kill_ring: Vec<String>,
    history_search: Option<(String, usize)>,
    pub search: Option<SearchState>,
    pub unseen: usize,
    last_message_count: usize,
    pub selection: Selection,
    pub mention: Option<MentionState>,
    mention_cache: Option<MentionFileCache>,
    mention_scan_rx: Option<std::sync::mpsc::Receiver<(String, Vec<String>)>>,
    mention_scan_root: Option<String>,
    pub pasted: Pasted,
    pub queue: QueueView,
    pub queue_selected: usize,
    pub queue_edit: Option<String>,
    pub queue_edit_id: Option<aox_api::MessageId>,
    pub queue_notice: Option<String>,
    pub mcp_servers: Vec<McpServerView>,
    pub mcp_selected: usize,
    pub mcp_notice: Option<String>,
    pub mcp_error: Option<String>,
    mcp_refresh_at: std::time::Instant,
    pub discover: Vec<MarketPluginView>,
    pub discover_selected: usize,
    pub discover_notice: Option<String>,
    pub discover_error: Option<String>,
    pub plugins: Vec<PluginView>,
    pub plugin_selected: usize,
    pub plugin_grant_edit: Option<aox_api::PluginSurfaceView>,
    pub plugin_grant_focus: usize,
    pub plugin_input: Option<String>,
    pub plugin_error: Option<String>,
    pub plugin_notice: Option<String>,
    notification_mode: aox_config::NotificationMode,
    notifications: Vec<String>,
    notified_plugin_messages: HashSet<aox_api::MessageId>,
    notifications_primed: bool,
    pub tasks: Vec<SubagentTaskView>,
    pub task_selected: usize,
    pub task_scroll: usize,
    pub task_inspect: bool,
    pub task_steer_edit: Option<String>,
    pub task_notice: Option<String>,
    pub timeline: Vec<LifecycleEntry>,
    pub timeline_selected: usize,
    pub activity_tab: ActivityTab,
    pub extension_tab: ExtensionTab,
    pub notices: NoticeCenter,
    pub notice_selected: usize,
    pub confirm: Option<ConfirmModel>,
    pub help_filter: String,
    pub help_selected: usize,
    pub i18n: I18n,
    pub(crate) transcript_cache: Option<TranscriptCache>,
    pub(crate) transcript_dirty: bool,
    pub metrics: aox_api::MetricsView,
    pub diagnostics_notice: Option<String>,
    pub theme: Theme,
    pub diff_expanded: bool,
    pub expanded_tool_cards: BTreeSet<ToolCallId>,
    pub catalog: Option<aox_api::ProviderCatalogView>,
    pub model_selection: aox_api::SelectionView,
    pub model_picker: Option<ModelPicker>,
    pub overlays: OverlayStack,
    focus: FocusManager,
    pub provider_selected: usize,
    pub provider_edit: Option<String>,
    pub provider_edit_kind: ProviderEditKind,
    pub provider_notice: Option<String>,
    pub provider_tests: BTreeMap<String, aox_api::ProviderTestView>,
    provider_test_rx: Option<
        std::sync::mpsc::Receiver<(
            String,
            Result<aox_api::ProviderTestView, aox_api::ProviderError>,
        )>,
    >,
    pub hits: HitMap,
    pub ui: Option<UiController>,
    pub transcript_view: Option<TranscriptView>,
    press: Option<(u16, u16)>,
    pending_click: Option<HitAction>,
    pressed_version: Option<u64>,
}

impl App {
    #[must_use]
    pub fn new(i18n: I18n) -> Self {
        Self {
            messages: std::sync::Arc::new(Vec::new()),
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
            status: AgentStatus::Idle,
            error: None,
            error_from_event: false,
            last_turn_end: None,
            queued_inputs: 0,
            usage: TokenUsage::default(),
            tool_cards: std::sync::Arc::new(Vec::new()),
            projections: None,
            todos: Vec::new(),
            deliverables: Vec::new(),
            workspace_changes: Vec::new(),
            commands: CommandRegistry::builtins(),
            recovery: RecoveryReport::default(),
            recovery_banner: false,
            pending_approval: None,
            last_approval_id: None,
            approval_choice: 0,
            approval_arm_ms: 0,
            approval_armed_at: 0,
            pending_bypass: None,
            pending_question: None,
            question_index: 0,
            question_selected: Vec::new(),
            question_answers: Vec::new(),
            question_custom: Vec::new(),
            question_scroll: 0,
            question_scroll_max: 0,
            goal: None,
            goal_notice: None,
            follow_tail: true,
            scroll_top: 0,
            transcript_max_scroll: 0,
            stream_text: String::new(),
            stream_reasoning: String::new(),
            tool_activity: None,
            should_quit: false,
            dirty: true,
            session_root: None,
            retention_days: aox_config::DEFAULT_RETENTION_DAYS,
            sessions: Vec::new(),
            picker: None,
            picker_filter: String::new(),
            switch_to: None,
            diagnostics: DiagnosticsView::default(),
            working_directory: String::new(),
            directory_picker: None,
            palette: None,
            settings_selected: 0,
            settings_edit: None,
            settings_notice: None,
            settings_view: None,
            jobs: Vec::new(),
            job_selected: 0,
            schedules: Vec::new(),
            schedule_selected: 0,
            schedule_notice: None,
            schedule_error: None,
            info_panel: None,
            later_count: 0,
            later_queue: Vec::new(),
            keybindings: KeyBindings::load_default(),
            pending_chord: None,
            vim_enabled: KeyBindings::load_default().vim
                || std::env::var("AOX_VIM").is_ok_and(|value| value == "1" || value == "true"),
            vim_mode: VimMode::Insert,
            vim_pending: None,
            kill_ring: Vec::new(),
            history_search: None,
            search: None,
            unseen: 0,
            last_message_count: 0,
            selection: Selection::default(),
            mention: None,
            mention_cache: None,
            mention_scan_rx: None,
            mention_scan_root: None,
            pasted: Pasted::default(),
            queue: QueueView::default(),
            queue_selected: 0,
            queue_edit: None,
            queue_edit_id: None,
            queue_notice: None,
            mcp_servers: Vec::new(),
            mcp_selected: 0,
            mcp_notice: None,
            mcp_error: None,
            mcp_refresh_at: std::time::Instant::now(),
            discover: Vec::new(),
            discover_selected: 0,
            discover_notice: None,
            discover_error: None,
            plugins: Vec::new(),
            plugin_selected: 0,
            plugin_grant_edit: None,
            plugin_grant_focus: 0,
            plugin_input: None,
            plugin_error: None,
            plugin_notice: None,
            notification_mode: aox_config::NotificationMode::Bell,
            notifications: Vec::new(),
            notified_plugin_messages: HashSet::new(),
            notifications_primed: false,
            tasks: Vec::new(),
            task_selected: 0,
            task_scroll: 0,
            task_inspect: false,
            task_steer_edit: None,
            task_notice: None,
            timeline: Vec::new(),
            timeline_selected: 0,
            activity_tab: ActivityTab::Tasks,
            extension_tab: ExtensionTab::Mcp,
            notices: NoticeCenter::default(),
            notice_selected: 0,
            confirm: None,
            help_filter: String::new(),
            help_selected: 0,
            i18n,
            transcript_cache: None,
            transcript_dirty: true,
            metrics: aox_api::MetricsView::default(),
            diagnostics_notice: None,
            theme: Theme::from_env(),
            diff_expanded: false,
            expanded_tool_cards: BTreeSet::new(),
            catalog: None,
            model_selection: aox_api::SelectionView::default(),
            model_picker: None,
            overlays: OverlayStack::new(),
            focus: initial_focus(),
            provider_selected: 0,
            provider_edit: None,
            provider_edit_kind: ProviderEditKind::Credential,
            provider_notice: None,
            provider_tests: BTreeMap::new(),
            provider_test_rx: None,
            hits: HitMap::default(),
            ui: None,
            transcript_view: None,
            press: None,
            pending_click: None,
            pressed_version: None,
        }
    }

    #[must_use]
    pub fn with_session_root(mut self, root: PathBuf) -> Self {
        self.session_root = Some(root);
        self
    }

    pub fn with_retention_days(mut self, days: u32) -> Self {
        self.retention_days = days;
        self
    }

    #[must_use]
    pub fn has_core(&self) -> bool {
        self.ui.as_ref().is_some_and(UiController::is_attached)
    }

    #[must_use]
    pub fn session_id(&self) -> Option<aox_api::SessionId> {
        self.ui.as_ref().and_then(UiController::session_id)
    }

    #[must_use]
    pub fn with_theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    #[must_use]
    pub fn with_notifications(mut self, mode: aox_config::NotificationMode) -> Self {
        self.notification_mode = mode;
        self
    }

    pub fn take_notifications(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notifications)
    }

    fn notify(&mut self, message: &str) {
        if let Some(sequence) =
            crate::notifications::escape_sequence(self.notification_mode, message)
        {
            self.notifications.push(sequence);
        }
    }

    fn push_notice(&mut self, level: NoticeLevel, notice: &Notice) {
        self.notices
            .push_coded(level, notice.text(), Some(notice.code().as_str()), now_ms());
    }

    fn push_notice_text(&mut self, level: NoticeLevel, message: String) {
        self.notices.push(level, message, now_ms());
    }

    /// Help rows generated from the action catalog and visible commands.
    #[must_use]
    pub fn help_entries(&self) -> Vec<(String, Option<String>, Action)> {
        let running = matches!(self.status, AgentStatus::Running | AgentStatus::Maintenance);
        let mut entries = crate::actions::ui_actions()
            .into_iter()
            .map(|action| {
                (
                    self.i18n.text(action.label_key),
                    Some(action.shortcut.to_string()),
                    action.action,
                )
            })
            .collect::<Vec<_>>();
        for command in self.commands.visible_commands(running) {
            entries.push((
                format!("/{}", command.name),
                Some(command.description.clone()),
                Action::RunCommand(command.name.clone()),
            ));
        }
        entries
    }

    #[must_use]
    pub fn filtered_help_entries(&self) -> Vec<(String, Option<String>, Action)> {
        let filter = self.help_filter.trim().to_lowercase();
        self.help_entries()
            .into_iter()
            .filter(|(label, detail, _)| {
                filter.is_empty()
                    || label.to_lowercase().contains(&filter)
                    || detail
                        .as_ref()
                        .is_some_and(|detail| detail.to_lowercase().contains(&filter))
            })
            .collect()
    }

    fn handle_help_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp => self.close_surface(Surface::Help),
            Action::Up => {
                self.help_selected = self.help_selected.saturating_sub(1);
            }
            Action::Down => {
                let count = self.filtered_help_entries().len();
                if count > 0 {
                    self.help_selected = (self.help_selected + 1).min(count - 1);
                }
            }
            Action::Backspace => {
                self.help_filter.pop();
                self.help_selected = 0;
            }
            Action::Char(character) => {
                self.help_filter.push(character);
                self.help_selected = 0;
            }
            Action::Submit => {
                if let Some((_, _, action)) = self
                    .filtered_help_entries()
                    .get(self.help_selected)
                    .cloned()
                {
                    self.close_surface(Surface::Help);
                    self.handle_action(action);
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    pub fn open_notifications(&mut self) {
        self.close_surface(Surface::Help);
        self.notice_selected = self.notices.items().len().saturating_sub(1);
        self.notices.mark_read();
        self.open_surface(Surface::Notifications);
    }

    fn observe_notifications(&mut self, had_approval: bool, had_question: bool) {
        let fresh = self
            .messages
            .iter()
            .filter(|message| {
                matches!(
                    &message.source,
                    aox_api::MessageSource::Plugin { name } if name == "aox.subagent"
                ) && !self.notified_plugin_messages.contains(&message.id)
            })
            .map(|message| message.id)
            .collect::<Vec<_>>();
        if !self.notifications_primed {
            for id in fresh {
                self.notified_plugin_messages.insert(id);
            }
            self.notifications_primed = true;
        } else {
            for id in fresh {
                self.notified_plugin_messages.insert(id);
                self.notify("AOX: subagent finished");
            }
        }
        if !had_approval && self.pending_approval.is_some() {
            self.notify("AOX: approval required");
        }
        if !had_question && self.pending_question.is_some() {
            self.notify("AOX: user question waiting");
        }
    }

    /// Sets how long a new approval ignores confirm keys. The production host
    /// uses a short delay; tests leave it at zero.
    pub fn set_approval_arm_ms(&mut self, milliseconds: u64) {
        self.approval_arm_ms = milliseconds;
    }

    pub fn with_core(mut self, core: CoreHandle) -> Self {
        self.messages = core.initial_messages();
        self.usage = core.initial_usage();
        self.last_turn_end = core.initial_turn_end();
        self.tool_cards = core.initial_tool_cards();
        self.recovery = core.initial_recovery();
        self.recovery_banner = self.recovery.recovered();
        self.diagnostics = core.diagnostics();
        self.goal = core.goal();
        self.working_directory = core.working_directory();
        let mcp_prompts = core
            .mcp_prompts()
            .into_iter()
            .map(|prompt| McpPromptCommand {
                server: prompt.server,
                name: prompt.name,
                description: prompt.description,
            })
            .collect::<Vec<_>>();
        let assembly = core.assembly().clone();
        self.commands = CommandRegistry::discover_with_mcp_prompts_selected(
            std::path::Path::new(&self.diagnostics.workspace),
            self.diagnostics.workspace_trusted,
            &assembly.command_files,
            &assembly.skill_roots,
            &mcp_prompts,
            assembly.skill_selection.as_deref(),
        );
        self.tasks = core.tasks();
        self.metrics = core.metrics();
        let snapshot = core.projections();
        self.sync_projections(&snapshot);
        self.projections = Some(snapshot);
        self.queued_inputs = core.queue().map_or(0, |queue| queue.len());
        let mention_root = if self.working_directory.is_empty() {
            self.diagnostics.workspace.clone()
        } else {
            self.working_directory.clone()
        };
        self.request_mention_scan(&mention_root);
        let (ui, initial) = UiController::attach(core, aox_api::SelectionSource::Tui);
        self.catalog = initial.catalog;
        self.model_selection = initial.selection;
        self.transcript_dirty = true;
        self.ui = Some(ui);
        self
    }

    fn surface_present(&self, surface: Surface) -> bool {
        match surface {
            Surface::Approval => self.pending_approval.is_some(),
            Surface::Question => self.pending_question.is_some(),
            Surface::Confirm => self.confirm.is_some(),
            Surface::DirectoryPicker => self.directory_picker.is_some(),
            Surface::Sessions => self.picker.is_some(),
            Surface::ModelPicker => self.model_picker.is_some(),
            Surface::Palette => self.palette.is_some(),
            Surface::Search => self.search.is_some(),
            Surface::Mention => self.mention.is_some(),
            Surface::InfoPanel => self.info_panel.is_some(),
            _ => self.overlays.contains_id(surface.id()),
        }
    }

    /// Rebuilds the single overlay order. Payload surfaces are derived from
    /// their Options; surfaces without a payload live in the stack itself.
    /// Kernels modals are re-asserted above user surfaces.
    pub fn sync_surfaces(&mut self) {
        let mut next = OverlayStack::new();
        for surface in Surface::ALL.iter().rev() {
            if self.surface_present(*surface) {
                next.open(surface.id(), surface.kind());
            }
        }
        self.overlays = next;
        self.sync_focus_scopes();
    }

    fn sync_focus_scopes(&mut self) {
        let open = self.focus.scope_ids().to_vec();
        for scope in open.iter().rev() {
            let Some(id) = scope.as_str().strip_prefix("overlay:") else {
                continue;
            };
            if !self.overlays.contains_id(id) {
                self.focus.close_scope(scope);
            }
        }
        for entry in self.overlays.iter() {
            let scope_id = scope_for_overlay(&entry.id);
            if self.focus.scope(&scope_id).is_some() {
                continue;
            }
            let kind = match entry.kind {
                aox_ui::OverlayKind::Modal => FocusScopeKind::Modal,
                aox_ui::OverlayKind::Popup => FocusScopeKind::Popup,
                aox_ui::OverlayKind::Panel => FocusScopeKind::Panel,
            };
            let target = FocusTarget::new(format!("{}.main", entry.id.as_str()), FocusRole::Pane);
            let _ = self
                .focus
                .open_scope(FocusScope::new(scope_id, kind).with_targets(vec![target]));
        }
    }

    #[must_use]
    pub fn focus(&self) -> &FocusManager {
        &self.focus
    }

    /// Renderer-neutral view used by the future GUI contract and parity tests.
    #[must_use]
    pub fn surface_view(&self) -> aox_ui::SurfaceView {
        aox_ui::SurfaceView::from_parts(
            &self.overlays,
            Some(&self.focus),
            self.notices.items().len(),
            self.pending_approval.is_some(),
            self.pending_question.is_some(),
        )
    }

    #[must_use]
    pub fn active_surface(&self) -> Option<Surface> {
        self.overlays
            .top()
            .and_then(|entry| Surface::from_id(entry.id.as_str()))
    }

    #[must_use]
    pub fn surface_open(&self, surface: Surface) -> bool {
        self.surface_present(surface)
    }

    pub fn open_surface(&mut self, surface: Surface) {
        self.overlays.open(surface.id(), surface.kind());
        self.sync_surfaces();
    }

    pub fn close_surface(&mut self, surface: Surface) {
        self.overlays.close(&surface.overlay_id());
        self.sync_surfaces();
    }

    pub fn toggle_surface(&mut self, surface: Surface) {
        if self.surface_open(surface) {
            self.close_surface(surface);
        } else {
            self.open_surface(surface);
        }
    }

    pub fn handle_action(&mut self, action: Action) {
        self.dirty = true;
        self.sync_surfaces();
        match self.active_surface() {
            Some(Surface::Approval) => {
                self.handle_approval_action(action);
                return;
            }
            Some(Surface::Question) => {
                self.handle_question_action(action);
                return;
            }
            Some(Surface::DirectoryPicker) => {
                self.handle_directory_picker_action(action);
                return;
            }
            Some(Surface::Sessions) => {
                self.handle_picker_action(action);
                return;
            }
            Some(Surface::ModelPicker) => {
                self.handle_model_picker_action(action);
                return;
            }
            Some(Surface::Providers) => {
                self.handle_providers_action(action);
                return;
            }
            Some(Surface::Palette) => {
                self.handle_palette_action(action);
                return;
            }
            Some(Surface::Confirm) => {
                self.handle_confirm_action(action);
                return;
            }
            Some(Surface::Activity) => {
                self.handle_activity_action(action);
                return;
            }
            Some(Surface::Extensions) => {
                self.handle_extensions_action(action);
                return;
            }
            Some(Surface::Notifications) => {
                self.handle_notifications_action(action);
                return;
            }
            Some(Surface::Settings) => {
                self.handle_settings_action(action);
                return;
            }
            Some(Surface::Diagnostics) => {
                self.handle_info_action(action);
                return;
            }
            Some(Surface::ErrorDetails) => {
                self.handle_error_details_action(action);
                return;
            }
            Some(Surface::InfoPanel) => {
                self.handle_info_panel_action(action);
                return;
            }
            Some(Surface::Help)
                if matches!(
                    &action,
                    Action::Char(_)
                        | Action::Backspace
                        | Action::Up
                        | Action::Down
                        | Action::Submit
                        | Action::Escape
                        | Action::CloseHelp
                ) =>
            {
                self.handle_help_action(action);
                return;
            }
            Some(Surface::Search) | Some(Surface::Mention) | Some(Surface::Help) | None => {}
        }
        match action {
            Action::Quit => self.should_quit = true,
            Action::ToggleHelp => self.toggle_surface(Surface::Help),
            Action::CloseHelp => self.close_surface(Surface::Help),
            Action::Submit => self.submit(),
            Action::SubmitNow => self.submit_with_priority(QueuePriority::Now),
            Action::SubmitLater => self.submit_with_priority(QueuePriority::Later),
            Action::Cancel => self.cancel_turn(),
            Action::Backspace => self.backspace(),
            Action::Delete => self.delete(),
            Action::CursorLeft => self.move_left(),
            Action::CursorRight => self.move_right(),
            Action::CursorHome => self.cursor_home(),
            Action::CursorEnd => self.cursor_end(),
            Action::HistoryPrev => self.history_prev(),
            Action::HistoryNext => self.history_next(),
            Action::HistorySearch => self.history_search_next(),
            Action::KillLine => self.kill_line(),
            Action::Yank => self.yank(),
            Action::SearchOpen => self.start_search(),
            Action::Newline => self.insert_text("\n"),
            Action::Paste(text) => {
                let folded = self.pasted.fold(&text);
                self.insert_text(&folded);
                self.refresh_mention();
            }
            Action::Char(character) => {
                let mut buffer = [0u8; 4];
                self.insert_text(character.encode_utf8(&mut buffer));
            }
            Action::ApprovalPrev => {
                self.approval_choice = self.approval_choice.saturating_sub(1);
            }
            Action::ApprovalNext => {
                self.approval_choice = (self.approval_choice + 1).min(2);
            }
            Action::ApprovalConfirm => {
                let outcome = match self.approval_choice {
                    1 => ApprovalOutcome::AllowedOnce,
                    2 => ApprovalOutcome::AllowedAlways,
                    _ => ApprovalOutcome::Rejected,
                };
                self.respond_approval(outcome);
            }
            Action::ApprovalDeny => self.respond_approval(ApprovalOutcome::Rejected),
            Action::ApprovalAllowOnce => self.respond_approval(ApprovalOutcome::AllowedOnce),
            Action::ApprovalAllowAlways => self.respond_approval(ApprovalOutcome::AllowedAlways),
            Action::QuestionSelect(_)
            | Action::QuestionInput(_)
            | Action::QuestionBackspace
            | Action::QuestionNext
            | Action::QuestionSkip
            | Action::QuestionCancel
            | Action::QuestionScroll(_)
            | Action::TabNext => {}
            Action::TabPrev => self.cycle_permission_mode(),
            Action::OpenModelPicker => self.open_model_picker(),
            Action::OpenNotifications => self.open_notifications(),
            Action::OpenSessions => {
                self.close_surface(Surface::Help);
                self.open_sessions();
            }
            Action::PaletteOpen => {
                self.close_surface(Surface::Help);
                self.palette = Some(PaletteState::default());
            }
            Action::SettingsOpen => self.open_settings(),
            Action::DiagnosticsOpen => {
                self.close_surface(Surface::Help);
                self.open_surface(Surface::Diagnostics);
                self.close_surface(Surface::Settings);
                self.close_surface(Surface::Activity);
                self.close_surface(Surface::Extensions);
                self.diagnostics_notice = None;
            }
            Action::QueueOpen => self.open_activity(ActivityTab::Queue),
            Action::TasksOpen => self.open_activity(ActivityTab::Tasks),
            Action::JobsOpen => self.open_activity(ActivityTab::Jobs),
            Action::ScheduleOpen => self.open_activity(ActivityTab::Schedules),
            Action::TimelineOpen => self.open_activity(ActivityTab::Timeline),
            Action::ErrorDetails => {
                if self.error.is_some() {
                    self.close_surface(Surface::Help);
                    self.open_surface(Surface::ErrorDetails);
                } else {
                    self.close_surface(Surface::ErrorDetails);
                }
            }
            Action::ToggleDiff => {
                self.diff_expanded = !self.diff_expanded;
                self.expanded_tool_cards.clear();
                self.transcript_dirty = true;
            }
            Action::CompactSession => self.compact_command(""),
            Action::Escape => {
                self.close_surface(Surface::Help);
            }
            Action::SessionNew | Action::SessionFork | Action::SessionPrune => {}
            Action::RunCommand(name) => self.run_command(&name),
            Action::Up => {
                if self.follow_tail {
                    self.follow_tail = false;
                    self.scroll_top = self.transcript_max_scroll.saturating_sub(3);
                } else {
                    self.scroll_top = self.scroll_top.saturating_sub(3);
                }
            }
            Action::Down => {
                if !self.follow_tail {
                    self.scroll_top = self
                        .scroll_top
                        .saturating_add(3)
                        .min(self.transcript_max_scroll);
                    if self.scroll_top >= self.transcript_max_scroll {
                        self.follow_tail = true;
                        self.unseen = 0;
                    }
                }
            }
            Action::None => {}
        }
    }

    pub fn submit(&mut self) {
        self.submit_with_priority(QueuePriority::Next);
    }

    /// Routes one terminal key through custom bindings, search, mention,
    /// Vim, and the built-in map in that order.
    fn handle_approval_action(&mut self, action: Action) {
        match action {
            Action::Quit => self.should_quit = true,
            Action::Cancel => self.cancel_turn(),
            Action::ApprovalPrev => {
                self.approval_choice = self.approval_choice.saturating_sub(1);
            }
            Action::ApprovalNext => {
                self.approval_choice = (self.approval_choice + 1).min(2);
            }
            Action::ApprovalConfirm => {
                let outcome = match self.approval_choice {
                    1 => ApprovalOutcome::AllowedOnce,
                    2 => ApprovalOutcome::AllowedAlways,
                    _ => ApprovalOutcome::Rejected,
                };
                self.respond_approval(outcome);
            }
            Action::ApprovalDeny => self.respond_approval(ApprovalOutcome::Rejected),
            Action::ApprovalAllowOnce => self.respond_approval(ApprovalOutcome::AllowedOnce),
            Action::ApprovalAllowAlways => self.respond_approval(ApprovalOutcome::AllowedAlways),
            _ => {}
        }
    }

    fn handle_error_details_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp | Action::ErrorDetails => {
                self.close_surface(Surface::ErrorDetails);
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn handle_info_panel_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp => self.info_panel = None,
            Action::Up => {
                if let Some(panel) = &mut self.info_panel {
                    panel.scroll = panel.scroll.saturating_sub(1);
                }
            }
            Action::Down => {
                if let Some(panel) = &mut self.info_panel {
                    panel.scroll = panel.scroll.saturating_add(1);
                }
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        self.keybindings.reload_if_changed();
        self.sync_surfaces();
        let top = self.active_surface();
        let context = self.key_context();
        match self
            .keybindings
            .resolve(context, key, self.pending_chord.as_deref())
        {
            Resolved::Pending(sequence) => {
                self.pending_chord = Some(sequence);
                return;
            }
            Resolved::Action(action) => {
                self.pending_chord = None;
                self.handle_action(action);
                return;
            }
            Resolved::None => self.pending_chord = None,
        }
        if top == Some(Surface::ModelPicker) {
            self.handle_model_picker_key(key);
            return;
        }
        if top == Some(Surface::Search) {
            self.handle_search_key(key);
            return;
        }
        if top == Some(Surface::Mention) {
            self.handle_mention_key(key);
            return;
        }
        let composer = self.composer_active() && top != Some(Surface::Help);
        if composer
            && self.vim_enabled
            && self.vim_mode == VimMode::Insert
            && key.code == KeyCode::Esc
        {
            self.vim_mode = VimMode::Normal;
            self.vim_pending = None;
            return;
        }
        if composer && self.vim_enabled && self.vim_mode == VimMode::Normal {
            self.handle_vim_key(key);
            return;
        }
        self.handle_action(map_key_with_question_mode(
            key,
            self.overlays.contains_id("help"),
            top == Some(Surface::Approval),
            top == Some(Surface::Sessions),
            top == Some(Surface::Question),
            self.question_free_text(),
        ));
    }

    fn key_context(&self) -> KeyContext {
        let top = self.active_surface();
        if top == Some(Surface::Search) {
            KeyContext::Search
        } else if top == Some(Surface::Mention) {
            KeyContext::Mention
        } else if top == Some(Surface::Palette) {
            KeyContext::Palette
        } else if top == Some(Surface::Activity) && self.activity_tab == ActivityTab::Queue {
            KeyContext::Queue
        } else if self.vim_enabled && self.vim_mode == VimMode::Normal && self.composer_active() {
            KeyContext::VimNormal
        } else if self.composer_active() {
            KeyContext::Composer
        } else {
            KeyContext::Global
        }
    }

    #[must_use]
    pub fn accepts_paste(&self) -> bool {
        self.pending_approval.is_none()
            && self.pending_question.is_none()
            && self
                .active_surface()
                .is_none_or(|surface| !surface.kind().blocks_input())
    }

    #[must_use]
    pub fn accepts_mouse(&self) -> bool {
        self.active_surface().is_some()
            || self.model_picker.is_some()
            || (self.composer_active() && self.search.is_none() && self.mention.is_none())
    }

    pub fn reset_hits(&mut self) {
        self.hits.begin_frame();
    }

    pub fn end_hits(&mut self) {
        self.hits.end_frame();
    }

    pub fn push_hit(&mut self, rect: ratatui::layout::Rect, action: HitAction) {
        self.hits.push(HitRegion { rect, action });
    }

    fn hit_at(&self, column: u16, row: u16) -> Option<HitAction> {
        self.hits.hit_at(column, row)
    }

    pub fn mouse_down(&mut self, column: u16, row: u16) {
        self.sync_surfaces();
        self.press = Some((column, row));
        self.pressed_version = None;
        if let Some(action) = self.hit_at(column, row) {
            self.pending_click = Some(action);
            self.pressed_version = Some(self.hits.version());
            return;
        }
        if self.active_surface().is_none() {
            self.selection.start(column, row);
        }
    }

    pub fn mouse_drag(&mut self, column: u16, row: u16) {
        self.sync_surfaces();
        if self.pending_click.is_some() {
            if let Some((x, y)) = self.press {
                if x != column || y != row {
                    self.pending_click = None;
                    self.pressed_version = None;
                    if self.active_surface().is_none() {
                        self.selection.start(x, y);
                        self.selection.drag(column, row);
                    }
                }
            }
            return;
        }
        if self.active_surface().is_none() {
            self.selection.drag(column, row);
        }
    }

    pub fn mouse_up(&mut self, column: u16, row: u16) -> Option<String> {
        self.press = None;
        if let Some(action) = self.pending_click.take() {
            let version = self.pressed_version.take();
            if version == Some(self.hits.version())
                && self.hit_at(column, row) == Some(action.clone())
            {
                self.run_hit(action);
            }
            return None;
        }
        self.pressed_version = None;
        self.finish_selection()
    }

    fn run_hit(&mut self, action: HitAction) {
        match action {
            HitAction::OpenModelPicker => self.open_model_picker(),
            HitAction::PickModel(index) => {
                if let Some(picker) = &mut self.model_picker {
                    if picker.selected == index {
                        self.confirm_model_picker();
                    } else {
                        picker.select_visible(index);
                    }
                }
            }
            HitAction::PickProvider(index) => {
                self.provider_selected = index;
                self.provider_edit = None;
            }
            HitAction::PickSession(index) => {
                let selected = self.picker.as_ref().map(|picker| picker.selected);
                if selected == Some(index) {
                    self.picker_choose();
                } else if let Some(picker) = &mut self.picker {
                    picker.selected = index;
                }
            }
            HitAction::PickTask(index) => {
                if index < self.tasks.len() {
                    if self.task_selected == index {
                        self.task_inspect = true;
                        self.task_scroll = 0;
                    } else {
                        self.task_selected = index;
                        self.task_scroll = 0;
                    }
                    self.dirty = true;
                }
            }
            HitAction::ChooseApproval(index) => {
                self.approval_choice = index.min(2);
                let outcome = match self.approval_choice {
                    1 => ApprovalOutcome::AllowedOnce,
                    2 => ApprovalOutcome::AllowedAlways,
                    _ => ApprovalOutcome::Rejected,
                };
                self.respond_approval(outcome);
            }
            HitAction::SelectQuestionOption(index) => {
                self.handle_question_action(Action::QuestionSelect(index));
            }
            HitAction::ToggleToolCard(call_id) => {
                if !self.expanded_tool_cards.remove(&call_id) {
                    self.expanded_tool_cards.insert(call_id);
                }
                self.transcript_dirty = true;
                self.dirty = true;
            }
            HitAction::Send => {
                if !self.input.trim().is_empty() {
                    self.submit();
                }
            }
            HitAction::Stop => self.cancel_turn(),
            HitAction::OpenSettings => self.handle_action(Action::SettingsOpen),
            HitAction::SelectActivityTab(index) => {
                if let Some(tab) = ActivityTab::from_index(index) {
                    self.open_activity(tab);
                }
            }
            HitAction::SelectExtensionTab(index) => {
                if let Some(tab) = ExtensionTab::from_index(index) {
                    self.open_extensions(tab);
                }
            }
            HitAction::PickNotice(index) => {
                self.notice_selected = index;
                self.notices.mark_read();
            }
            HitAction::OpenNotifications => self.open_notifications(),
            HitAction::OpenErrorDetails => self.handle_action(Action::ErrorDetails),
            HitAction::ConfirmAccept => self.accept_confirm(),
            HitAction::ConfirmCancel => self.confirm = None,
        }
    }

    pub fn open_model_picker(&mut self) {
        self.close_surface(Surface::Help);
        let Some(ui) = &self.ui else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        self.catalog = ui.catalog();
        self.model_selection = ui.selection();
        let Some(catalog) = &self.catalog else {
            self.error = Some(Notice::new(
                aox_api::ErrorCode::CoreConfig,
                "the provider catalog is unavailable",
            ));
            return;
        };
        self.model_picker = Some(ModelPicker::new(catalog, &self.model_selection));
    }

    fn handle_model_picker_key(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('d') {
            self.set_default_model_from_picker();
            self.dirty = true;
            return;
        }
        match key.code {
            KeyCode::Esc => self.model_picker = None,
            KeyCode::Enter => self.confirm_model_picker(),
            KeyCode::Up => {
                if let Some(picker) = &mut self.model_picker {
                    picker.move_by(-1);
                }
            }
            KeyCode::Down => {
                if let Some(picker) = &mut self.model_picker {
                    picker.move_by(1);
                }
            }
            KeyCode::PageUp => {
                if let Some(picker) = &mut self.model_picker {
                    picker.move_by(-8);
                }
            }
            KeyCode::PageDown => {
                if let Some(picker) = &mut self.model_picker {
                    picker.move_by(8);
                }
            }
            KeyCode::Home => {
                if let Some(picker) = &mut self.model_picker {
                    picker.home();
                }
            }
            KeyCode::End => {
                if let Some(picker) = &mut self.model_picker {
                    picker.end();
                }
            }
            KeyCode::Left => {
                if let Some(picker) = &mut self.model_picker {
                    picker.cycle_effort(-1);
                }
            }
            KeyCode::Right | KeyCode::Tab => {
                if let Some(picker) = &mut self.model_picker {
                    picker.cycle_effort(1);
                }
            }
            KeyCode::BackTab => {
                if let Some(picker) = &mut self.model_picker {
                    picker.cycle_effort(-1);
                }
            }
            KeyCode::Backspace => {
                if let Some(picker) = &mut self.model_picker {
                    picker.backspace();
                }
            }
            KeyCode::Char(character) if !control => {
                if let Some(picker) = &mut self.model_picker {
                    picker.push_char(character);
                }
            }
            _ => {}
        }
        self.dirty = true;
    }

    fn handle_model_picker_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp | Action::OpenModelPicker => {
                self.model_picker = None;
            }
            Action::Up => {
                if let Some(picker) = &mut self.model_picker {
                    picker.move_by(-1);
                }
            }
            Action::Down => {
                if let Some(picker) = &mut self.model_picker {
                    picker.move_by(1);
                }
            }
            Action::Submit => self.confirm_model_picker(),
            Action::Char(character) => {
                if let Some(picker) = &mut self.model_picker {
                    picker.push_char(character);
                }
            }
            Action::Backspace => {
                if let Some(picker) = &mut self.model_picker {
                    picker.backspace();
                }
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn set_default_model_from_picker(&mut self) {
        let Some(selection) = self.model_picker.as_ref().and_then(ModelPicker::selection) else {
            return;
        };
        let result = {
            let Some(ui) = &mut self.ui else {
                self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
                return;
            };
            ui.dispatch(UiIntent::SelectModel {
                selection,
                scope: aox_api::SelectionScope::Default,
            })
        };
        match result {
            Ok(_) => {
                self.model_picker = None;
                self.push_notice_text(NoticeLevel::Success, self.i18n.text("model-default-saved"));
            }
            Err(error) => self.error = Some(error.notice()),
        }
        self.dirty = true;
    }

    fn confirm_model_picker(&mut self) {
        let Some(selection) = self.model_picker.as_ref().and_then(ModelPicker::selection) else {
            return;
        };
        let result = {
            let Some(ui) = &mut self.ui else {
                self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
                return;
            };
            ui.dispatch(UiIntent::SelectModel {
                selection,
                scope: aox_api::SelectionScope::Session,
            })
        };
        match result {
            Ok(outcome) => {
                if let Some(view) = outcome.selection {
                    self.model_selection = view;
                }
                self.model_picker = None;
                if !self.model_selection.pending {
                    self.error = None;
                }
            }
            Err(error) => {
                self.error = Some(error.notice());
            }
        }
        self.dirty = true;
    }

    pub fn open_providers(&mut self) {
        self.close_surface(Surface::Help);
        if let Some(ui) = &self.ui {
            self.catalog = ui.catalog();
        } else if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
            self.catalog = core.provider_catalog();
        }
        self.open_surface(Surface::Providers);
        self.provider_selected = 0;
        self.provider_edit = None;
        self.provider_edit_kind = ProviderEditKind::Credential;
        self.provider_notice = None;
    }

    fn selected_provider_id(&self) -> Option<String> {
        let catalog = self.catalog.as_ref()?;
        catalog
            .providers
            .get(self.provider_selected)
            .map(|provider| provider.id.clone())
    }

    fn handle_providers_action(&mut self, action: Action) {
        if self.provider_edit.is_some() {
            match action {
                Action::Escape => {
                    self.provider_edit = None;
                    self.provider_edit_kind = ProviderEditKind::Credential;
                }
                Action::Backspace => {
                    if let Some(input) = &mut self.provider_edit {
                        input.pop();
                    }
                }
                Action::Submit => self.save_provider_edit(),
                Action::Char(character) => {
                    if let Some(input) = &mut self.provider_edit {
                        input.push(character);
                    }
                }
                Action::Quit => self.should_quit = true,
                _ => {}
            }
            return;
        }
        match action {
            Action::Escape | Action::CloseHelp => {
                self.provider_edit_kind = ProviderEditKind::Credential;
                self.close_surface(Surface::Providers);
            }
            Action::Up => {
                self.provider_selected = self.provider_selected.saturating_sub(1);
                self.provider_edit = None;
                self.provider_edit_kind = ProviderEditKind::Credential;
            }
            Action::Down => {
                let count = self
                    .catalog
                    .as_ref()
                    .map_or(0, |catalog| catalog.providers.len());
                if count > 0 {
                    self.provider_selected =
                        (self.provider_selected + 1).min(count.saturating_sub(1));
                }
                self.provider_edit = None;
                self.provider_edit_kind = ProviderEditKind::Credential;
            }
            Action::Submit => {
                if self.selected_provider_id().is_some() {
                    self.provider_edit = Some(String::new());
                    self.provider_edit_kind = ProviderEditKind::Credential;
                    self.provider_notice = None;
                }
            }
            Action::Char('a') | Action::Char('A') => {
                self.provider_edit = Some(String::new());
                self.provider_edit_kind = ProviderEditKind::Provider;
                self.provider_notice = Some(self.i18n.text("providers-usage-provider"));
            }
            Action::Char('m') | Action::Char('M') => {
                if let Some(provider) = self.selected_provider_id() {
                    self.provider_edit = Some(format!("{provider} "));
                    self.provider_edit_kind = ProviderEditKind::Model;
                    self.provider_notice = Some(self.i18n.text("providers-usage-model"));
                }
            }
            Action::Char('d') | Action::Char('D') => {
                if let Some(provider) = self.selected_provider_id() {
                    self.confirm = Some(
                        ConfirmModel::new(
                            "confirm-delete-provider-title",
                            self.i18n.text_args(
                                "confirm-delete-provider-message",
                                &[("name", provider.as_str())],
                            ),
                            aox_ui::ActionRef::new(aox_ui::ActionId::new("provider.remove")),
                        )
                        .destructive()
                        .with_context(provider),
                    );
                }
            }
            Action::Char('t') | Action::Char('T') => self.test_selected_provider(),
            Action::Char('x') | Action::Char('X') => self.clear_selected_credential(),
            Action::Char('r') | Action::Char('R') => self.reload_providers(),
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn save_provider_edit(&mut self) {
        match self.provider_edit_kind {
            ProviderEditKind::Credential => self.save_provider_credential(),
            ProviderEditKind::Provider => self.save_provider_definition(),
            ProviderEditKind::Model => self.save_provider_model(),
        }
    }

    fn save_provider_definition(&mut self) {
        let Some(input) = self.provider_edit.take() else {
            return;
        };
        self.provider_edit_kind = ProviderEditKind::Credential;
        let mut parts = input.split_whitespace();
        let (Some(id), Some(kind), Some(key), Some(upstream)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            self.provider_notice = Some(self.i18n.text("providers-usage-provider"));
            return;
        };
        if !matches!(kind, "mock" | "openai" | "openai-compatible" | "anthropic") {
            self.provider_notice = Some(self.i18n.text("providers-unknown-kind"));
            return;
        }
        let credential = match kind {
            "mock" => None,
            "anthropic" => Some("ANTHROPIC_API_KEY".to_string()),
            _ => Some("OPENAI_API_KEY".to_string()),
        };
        let auth = if credential.is_some() {
            aox_config::ProviderAuth::Credential
        } else {
            aox_config::ProviderAuth::None
        };
        let provider = aox_config::ProviderConfigPatch {
            id: id.to_string(),
            kind: kind.to_string(),
            display_name: None,
            auth,
            credential,
            base_url: None,
        };
        let model = aox_config::ModelConfigPatch {
            provider: id.to_string(),
            key: key.to_string(),
            model: upstream.to_string(),
            display_name: None,
            context_window: Some(aox_types::model_context_window(upstream)),
            max_output_tokens: Some(aox_types::model_max_output_tokens(upstream)),
            ..Default::default()
        };
        let unavailable = self.i18n.text("error-core-unavailable");
        let result = self.ui.as_ref().and_then(UiController::core).map_or_else(
            || Err(unavailable),
            |core| {
                core.add_provider(provider, model, true)
                    .map_err(|error| error.message)
            },
        );
        match result {
            Ok(()) => {
                self.provider_notice = Some(self.i18n.text("providers-added"));
                self.reload_providers();
            }
            Err(message) => self.provider_notice = Some(message),
        }
    }

    fn save_provider_model(&mut self) {
        let Some(input) = self.provider_edit.take() else {
            return;
        };
        self.provider_edit_kind = ProviderEditKind::Credential;
        let mut parts = input.split_whitespace();
        let (Some(provider), Some(key), Some(model)) = (parts.next(), parts.next(), parts.next())
        else {
            self.provider_notice = Some(self.i18n.text("providers-usage-model"));
            return;
        };
        let patch = aox_config::ModelConfigPatch {
            provider: provider.to_string(),
            key: key.to_string(),
            model: model.to_string(),
            display_name: None,
            context_window: Some(aox_types::model_context_window(model)),
            max_output_tokens: Some(aox_types::model_max_output_tokens(model)),
            ..Default::default()
        };
        let unavailable = self.i18n.text("error-core-unavailable");
        let result = self.ui.as_ref().and_then(UiController::core).map_or_else(
            || Err(unavailable),
            |core| {
                core.update_model_config(&patch)
                    .map_err(|error| error.message)
            },
        );
        match result {
            Ok(()) => {
                self.provider_notice = Some(self.i18n.text("providers-model-added"));
                self.reload_providers();
            }
            Err(message) => self.provider_notice = Some(message),
        }
    }

    fn save_provider_credential(&mut self) {
        let Some(provider) = self.selected_provider_id() else {
            return;
        };
        let Some(secret) = self.provider_edit.take() else {
            return;
        };
        if secret.trim().is_empty() {
            self.provider_notice = Some(self.i18n.text("providers-credential-empty"));
            return;
        }
        let result = {
            let Some(ui) = &mut self.ui else {
                self.provider_notice = Some(self.i18n.text("error-core-unavailable"));
                return;
            };
            ui.dispatch(UiIntent::SetCredential {
                provider: provider.clone(),
                secret: aox_api::SecretString::new(secret.trim()),
            })
            .map(|_| (ui.catalog(), ui.selection()))
        };
        match result {
            Ok((catalog, selection)) => {
                self.catalog = catalog;
                self.model_selection = selection;
                self.provider_notice = Some(
                    self.i18n
                        .text_args("providers-credential-stored", &[("provider", &provider)]),
                );
            }
            Err(error) => {
                self.provider_notice = Some(format!("{provider}: {error}"));
            }
        }
        self.dirty = true;
    }

    fn clear_selected_credential(&mut self) {
        let Some(provider) = self.selected_provider_id() else {
            return;
        };
        let result = {
            let Some(ui) = &mut self.ui else {
                self.provider_notice = Some(self.i18n.text("error-core-unavailable"));
                return;
            };
            ui.dispatch(UiIntent::ClearCredential {
                provider: provider.clone(),
            })
            .map(|_| (ui.catalog(), ui.selection()))
        };
        match result {
            Ok((catalog, selection)) => {
                self.catalog = catalog;
                self.model_selection = selection;
                self.provider_notice = Some(
                    self.i18n
                        .text_args("providers-credential-cleared", &[("provider", &provider)]),
                );
            }
            Err(error) => {
                self.provider_notice = Some(format!("{provider}: {error}"));
            }
        }
        self.dirty = true;
    }

    fn reload_providers(&mut self) {
        let result = {
            let Some(ui) = &mut self.ui else {
                return;
            };
            ui.dispatch(UiIntent::ReloadCatalog).map(|_| ui.catalog())
        };
        match result {
            Ok(catalog) => {
                self.catalog = catalog;
                self.provider_notice = Some(self.i18n.text("providers-catalog-reloaded"));
            }
            Err(error) => {
                self.provider_notice = Some(error.to_string());
            }
        }
        self.dirty = true;
    }

    fn test_selected_provider(&mut self) {
        let Some(provider) = self.selected_provider_id() else {
            return;
        };
        let Some(core) = self.ui.as_ref().and_then(|ui| ui.core().cloned()) else {
            self.provider_notice = Some(self.i18n.text("error-core-unavailable"));
            return;
        };
        if self.provider_test_rx.is_some() {
            self.provider_notice = Some(self.i18n.text("providers-test-running"));
            return;
        }
        let (sender, receiver) = std::sync::mpsc::channel();
        let target = provider.clone();
        std::thread::spawn(move || {
            let result = core.test_provider(&target);
            let _ = sender.send((target, result));
        });
        self.provider_test_rx = Some(receiver);
        self.provider_notice = Some(
            self.i18n
                .text_args("providers-testing", &[("provider", &provider)]),
        );
        self.dirty = true;
    }

    /// Completes a mouse selection against exactly the rows last drawn,
    /// including the scroll offset and live stream lines.
    pub fn finish_selection(&mut self) -> Option<String> {
        let view = self.transcript_view.as_ref()?;
        self.selection.take_text(&view.lines, view.top_row)
    }

    pub fn composer_active(&self) -> bool {
        self.pending_approval.is_none()
            && self.pending_question.is_none()
            && self.confirm.is_none()
            && self.directory_picker.is_none()
            && self.picker.is_none()
            && self.model_picker.is_none()
            && self.palette.is_none()
            && self.info_panel.is_none()
            && !self.overlays.top_blocks_input()
    }

    pub fn start_search(&mut self) {
        self.search = Some(SearchState {
            editing: true,
            ..SearchState::default()
        });
    }

    fn update_search(&mut self) {
        let Some(query) = self
            .search
            .as_ref()
            .map(|search| search.query.clone())
            .filter(|query| !query.is_empty())
        else {
            if let Some(search) = &mut self.search {
                search.matches.clear();
                search.index = 0;
            }
            return;
        };
        let lower = query.to_lowercase();
        let matches = self
            .transcript_cache
            .as_ref()
            .map(|cache| {
                cache
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(_, line)| line_text(line).to_lowercase().contains(&lower))
                    .map(|(index, _)| index)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if let Some(search) = &mut self.search {
            search.matches = matches;
            search.index = search.index.min(search.matches.len().saturating_sub(1));
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        let editing = self.search.as_ref().is_some_and(|search| search.editing);
        if editing {
            match key.code {
                KeyCode::Esc => {
                    self.search = None;
                    return;
                }
                KeyCode::Enter => {
                    if let Some(search) = &mut self.search {
                        search.editing = false;
                    }
                    self.jump_search(0);
                    return;
                }
                KeyCode::Backspace => {
                    if let Some(search) = &mut self.search {
                        search.query.pop();
                    }
                }
                KeyCode::Char(character)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    if let Some(search) = &mut self.search {
                        search.query.push(character);
                    }
                }
                _ => return,
            }
            self.update_search();
            return;
        }
        match key.code {
            KeyCode::Char('n') => self.jump_search(1),
            KeyCode::Char('N') => self.jump_search(-1),
            KeyCode::Esc => self.search = None,
            KeyCode::Char('/') => {
                if let Some(search) = &mut self.search {
                    search.editing = true;
                }
            }
            _ => {}
        }
    }

    fn jump_search(&mut self, direction: i32) {
        let Some(search) = &mut self.search else {
            return;
        };
        if search.matches.is_empty() {
            return;
        }
        let length = search.matches.len() as i32;
        let next = (search.index as i32 + direction).rem_euclid(length) as usize;
        search.index = next;
        let line = search.matches[next];
        self.follow_tail = false;
        self.scroll_top = line.saturating_sub(2);
    }

    fn request_mention_scan(&mut self, root: &str) {
        if root.is_empty() {
            return;
        }
        if self.mention_scan_root.as_deref() == Some(root) {
            return;
        }
        let target = root.to_string();
        let (sender, receiver) = std::sync::mpsc::channel();
        self.mention_scan_root = Some(target.clone());
        self.mention_scan_rx = Some(receiver);
        std::thread::spawn(move || {
            let files = input::collect_workspace_files(Path::new(&target));
            let _ = sender.send((target, files));
        });
    }

    fn poll_mention_scan(&mut self) -> bool {
        let Some(receiver) = &self.mention_scan_rx else {
            return false;
        };
        match receiver.try_recv() {
            Ok((root, files)) => {
                self.mention_cache = Some(MentionFileCache {
                    root,
                    files,
                    refreshed_at: std::time::Instant::now(),
                });
                self.mention_scan_rx = None;
                self.mention_scan_root = None;
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.mention_scan_rx = None;
                self.mention_scan_root = None;
                false
            }
        }
    }

    fn refresh_mention(&mut self) {
        self.poll_mention_scan();
        let Some((start, query)) = input::mention_query(&self.input, self.cursor) else {
            self.mention = None;
            return;
        };
        let root = if self.working_directory.is_empty() {
            self.diagnostics.workspace.clone()
        } else {
            self.working_directory.clone()
        };
        let candidates = match &self.mention_cache {
            Some(cache) if cache.root == root => {
                let ranked = input::rank_mention_candidates(&cache.files, &query);
                if cache.refreshed_at.elapsed() >= MENTION_CACHE_TTL {
                    self.request_mention_scan(&root);
                }
                ranked
            }
            _ if self.has_core() => {
                self.request_mention_scan(&root);
                Vec::new()
            }
            _ => {
                let files = input::collect_workspace_files(Path::new(&root));
                let ranked = input::rank_mention_candidates(&files, &query);
                self.mention_cache = Some(MentionFileCache {
                    root,
                    files,
                    refreshed_at: std::time::Instant::now(),
                });
                ranked
            }
        };
        if candidates.is_empty() {
            self.mention = None;
            return;
        }
        let selected = self
            .mention
            .as_ref()
            .filter(|mention| mention.start == start && mention.query == query)
            .map_or(0, |mention| mention.selected.min(candidates.len() - 1));
        self.mention = Some(MentionState {
            start,
            cursor: self.cursor,
            query,
            candidates,
            selected,
        });
    }

    fn handle_mention_key(&mut self, key: KeyEvent) {
        let count = self
            .mention
            .as_ref()
            .map_or(0, |mention| mention.candidates.len());
        match key.code {
            KeyCode::Esc => self.mention = None,
            KeyCode::Up => {
                if let Some(mention) = &mut self.mention {
                    mention.selected = mention.selected.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                if let Some(mention) = &mut self.mention {
                    mention.selected = (mention.selected + 1).min(count.saturating_sub(1));
                }
            }
            KeyCode::Enter | KeyCode::Tab => {
                if let Some(mention) = self.mention.take() {
                    if let Some(path) = mention.candidates.get(mention.selected) {
                        self.input = input::replace_mention(
                            &self.input,
                            mention.start,
                            mention.cursor,
                            path,
                        );
                        self.cursor = mention.start + path.chars().count() + 2;
                    }
                }
            }
            KeyCode::Backspace => {
                self.backspace();
                self.refresh_mention();
            }
            KeyCode::Char(character)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.insert_text(&character.to_string());
                self.refresh_mention();
            }
            _ => {}
        }
    }

    fn handle_vim_key(&mut self, key: KeyEvent) {
        let character = match key.code {
            KeyCode::Char(character) => Some(character),
            _ => None,
        };
        if let Some(pending) = self.vim_pending.take() {
            if pending == 'd' && character == Some('d') {
                self.kill_line();
                return;
            }
            if pending == 'y' && character == Some('y') {
                self.kill_line();
                return;
            }
        }
        if key.code == KeyCode::Esc {
            self.vim_pending = None;
            return;
        }
        match character {
            Some('h') => self.move_left(),
            Some('l') => self.move_right(),
            Some('0') => self.cursor_home(),
            Some('$') => self.cursor_end(),
            Some('i') => self.vim_mode = VimMode::Insert,
            Some('a') => {
                self.move_right();
                self.vim_mode = VimMode::Insert;
            }
            Some('A') => {
                self.cursor_end();
                self.vim_mode = VimMode::Insert;
            }
            Some('x') => self.delete(),
            Some('d') | Some('y') => self.vim_pending = character,
            Some('p') => self.yank(),
            Some('u') => {
                self.kill_ring.pop();
            }
            _ => {}
        }
    }

    fn kill_line(&mut self) {
        let start = self.input[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1);
        let end = self.input[self.cursor..]
            .find('\n')
            .map_or(self.input.len(), |index| self.cursor + index);
        if start == end {
            return;
        }
        let killed = self.input[start..end].to_string();
        self.input.replace_range(start..end, "");
        self.cursor = start;
        self.kill_ring.push(killed);
        self.refresh_mention();
    }

    fn yank(&mut self) {
        let Some(text) = self.kill_ring.last().cloned() else {
            return;
        };
        self.input.insert_str(self.cursor, &text);
        self.cursor += text.len();
        self.refresh_mention();
    }

    fn history_search_next(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let query = self
            .history_search
            .as_ref()
            .map(|(query, _)| query.clone())
            .unwrap_or_else(|| self.input.clone());
        let start = self
            .history_search
            .as_ref()
            .map_or(0, |(_, index)| index + 1);
        let lower = query.to_lowercase();
        let matches = self
            .history
            .iter()
            .rev()
            .filter(|entry| entry.to_lowercase().contains(&lower))
            .collect::<Vec<_>>();
        if matches.is_empty() {
            return;
        }
        let index = start % matches.len();
        self.input = matches[index].clone();
        self.cursor = self.input.len();
        self.history_search = Some((query, index));
        self.refresh_mention();
    }

    fn note_message_count(&mut self) {
        let count = self.messages.len();
        if count > self.last_message_count && !self.follow_tail {
            self.unseen = self.unseen.saturating_add(count - self.last_message_count);
        }
        if self.follow_tail {
            self.unseen = 0;
        }
        self.last_message_count = count;
    }

    /// The latest user prompt, shown while the transcript is scrolled up.
    #[must_use]
    pub fn sticky_prompt(&self) -> Option<String> {
        if self.follow_tail {
            return None;
        }
        self.messages
            .iter()
            .find(|message| message.role == MessageRole::User)
            .map(|message| message.text())
            .map(|text| text.lines().next().unwrap_or_default().to_string())
    }

    pub fn submit_with_priority(&mut self, priority: QueuePriority) {
        let input = self.input.trim().to_string();
        if input.is_empty() {
            return;
        }
        self.error = None;
        self.error_from_event = false;
        self.goal_notice = None;
        let mut message_text = input.clone();
        match self.commands.parse(&input) {
            ParsedCommand::Builtin { builtin, args } => {
                self.remember_input(&input);
                self.clear_composer();
                self.run_builtin(builtin, &args);
                return;
            }
            ParsedCommand::Cd(path) => {
                self.remember_input(&input);
                self.clear_composer();
                self.change_directory(&path);
                return;
            }
            ParsedCommand::AddDir(args) => {
                self.remember_input(&input);
                self.clear_composer();
                self.add_directory(&args);
                return;
            }
            ParsedCommand::Goal(args) => {
                self.remember_input(&input);
                self.clear_composer();
                self.run_goal_command(&args);
                return;
            }
            ParsedCommand::Plan(args) => {
                let args = args.trim().to_string();
                if args.eq_ignore_ascii_case("off") {
                    self.remember_input(&input);
                    self.clear_composer();
                    self.plan_command("off");
                    return;
                }
                self.plan_command("");
                if self.error.is_some() {
                    return;
                }
                if args.is_empty() {
                    self.remember_input(&input);
                    self.clear_composer();
                    return;
                }
                message_text = args;
            }
            ParsedCommand::Prompt(prompt) => {
                let command_name = input
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("command")
                    .to_string();
                let was_fork = prompt.fork;
                let Some(text) = self.invoke_prompt(&command_name, prompt) else {
                    if was_fork && self.error.is_none() {
                        self.remember_input(&input);
                        self.clear_composer();
                    }
                    return;
                };
                message_text = text;
            }
            ParsedCommand::Panel { panel, args } => {
                self.remember_input(&input);
                self.clear_composer();
                self.run_panel(panel, &args);
                return;
            }
            ParsedCommand::Skill {
                name: skill_name,
                text,
                allowed_tools,
                model,
                effort,
                fork,
                agent,
            } => {
                if self.invoke_skill(
                    &skill_name,
                    &text,
                    &allowed_tools,
                    model,
                    effort,
                    fork,
                    agent,
                ) {
                    self.remember_input(&input);
                    self.clear_composer();
                    return;
                }
                message_text = text;
            }
            ParsedCommand::McpPrompt {
                server,
                name,
                arguments,
            } => {
                self.remember_input(&input);
                self.clear_composer();
                self.run_mcp_prompt(&server, &name, &arguments);
                return;
            }
            ParsedCommand::Unknown(name) => {
                self.error = Some(Notice::new(
                    aox_api::ErrorCode::InvalidInput,
                    format!("unknown command: /{name}"),
                ));
                return;
            }
            ParsedCommand::None => {}
        }
        let message_text = self.pasted.expand(&message_text);
        self.pasted.clear();
        self.mention = None;
        self.submit_message_text(&input, &message_text, priority);
    }

    fn submit_message_text(&mut self, original: &str, message_text: &str, priority: QueuePriority) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        self.follow_tail = true;
        self.unseen = 0;
        self.scroll_top = 0;
        let workspace = if self.diagnostics.workspace.is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            std::path::PathBuf::from(&self.diagnostics.workspace)
        };
        let store = self
            .ui
            .as_ref()
            .and_then(UiController::core)
            .map(|core| core.attachments());
        let message =
            match crate::attachments::user_message(message_text, &workspace, store.as_deref()) {
                Ok(message) => message,
                Err(error) => {
                    self.error = Some(Notice::new(aox_api::ErrorCode::InvalidInput, error));
                    return;
                }
            };
        let running = self.status == AgentStatus::Running;
        if running && priority == QueuePriority::Later {
            self.later_queue.push(message);
            self.later_count = self.later_queue.len();
            self.remember_input(original);
            self.clear_composer();
            return;
        }
        let submitted = if running && priority == QueuePriority::Now {
            core.steer_message(message)
        } else {
            core.submit_message(message)
        };
        if let Err(error) = submitted {
            self.error = Some(error.notice());
            return;
        }
        self.transcript_dirty |= self.recovery_banner;
        self.recovery_banner = false;
        self.remember_input(original);
        self.clear_composer();
    }

    /// Drains the Later queue once the core is idle and has nothing queued.
    fn flush_later(&mut self) {
        if self.status != AgentStatus::Idle || self.queued_inputs > 0 {
            return;
        }
        let Some(message) = self.later_queue.first().cloned() else {
            return;
        };
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            return;
        };
        if core.submit_message(message).is_ok() {
            self.later_queue.remove(0);
            self.later_count = self.later_queue.len();
        }
    }

    fn remember_input(&mut self, input: &str) {
        self.history.push(input.to_string());
        if self.history.len() > 200 {
            self.history.remove(0);
        }
        self.history_index = None;
        self.history_draft.clear();
    }

    fn clear_composer(&mut self) {
        self.input.clear();
        self.cursor = 0;
    }

    fn insert_text(&mut self, text: &str) {
        let text = sanitize_text(text);
        if text.is_empty() {
            return;
        }
        self.input.insert_str(self.cursor, &text);
        self.cursor += text.len();
        self.history_index = None;
        self.refresh_mention();
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let previous = self.input[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index);
        self.input.drain(previous..self.cursor);
        self.cursor = previous;
        self.history_index = None;
        self.refresh_mention();
    }

    fn delete(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        let next = self.input[self.cursor..]
            .grapheme_indices(true)
            .nth(1)
            .map_or(self.input.len(), |(index, _)| self.cursor + index);
        self.input.drain(self.cursor..next);
        self.history_index = None;
        self.refresh_mention();
    }

    fn move_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor = self.input[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index);
        self.refresh_mention();
    }

    fn move_right(&mut self) {
        if self.cursor >= self.input.len() {
            return;
        }
        self.cursor = self.input[self.cursor..]
            .grapheme_indices(true)
            .nth(1)
            .map_or(self.input.len(), |(index, _)| self.cursor + index);
        self.refresh_mention();
    }

    fn cursor_home(&mut self) {
        self.cursor = self.input[..self.cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1);
    }

    fn cursor_end(&mut self) {
        self.cursor = self.input[self.cursor..]
            .find('\n')
            .map_or(self.input.len(), |index| self.cursor + index);
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_index {
            None => {
                self.history_draft = self.input.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.history_index = Some(index);
        self.set_input(self.history[index].clone());
    }

    fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.history.len() {
            self.history_index = Some(index + 1);
            self.set_input(self.history[index + 1].clone());
        } else {
            self.history_index = None;
            let draft = self.history_draft.clone();
            self.set_input(draft);
        }
    }

    fn set_input(&mut self, input: String) {
        self.input = input;
        self.cursor = self.input.len();
        self.refresh_mention();
    }

    pub fn drain_events(&mut self) -> bool {
        let notices_before = self.notices.items().len();
        self.notices.prune(now_ms());
        if self.notices.items().len() != notices_before {
            self.notice_selected = self
                .notice_selected
                .min(self.notices.items().len().saturating_sub(1));
            self.dirty = true;
        }
        if self.poll_mention_scan() {
            if self.mention.is_some() || input::mention_query(&self.input, self.cursor).is_some() {
                self.refresh_mention();
            }
            self.dirty = true;
        }
        if self.surface_open(Surface::Extensions)
            && self.mcp_refresh_at.elapsed() >= std::time::Duration::from_millis(750)
        {
            self.mcp_refresh_at = std::time::Instant::now();
            self.refresh_mcp();
            self.dirty = true;
        }
        let poll = self
            .ui
            .as_mut()
            .map(UiController::poll_events)
            .unwrap_or_default();
        if let Some(dropped) = poll.lagged {
            self.error_from_event = true;
            self.error = Some(Notice::new(
                aox_api::ErrorCode::EventLag,
                format!("dropped {dropped}"),
            ));
        }
        if poll.closed {
            self.error_from_event = true;
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreClosed));
        }
        let had_events = !poll.events.is_empty();
        for event in poll.events {
            if let Some(ui) = &mut self.ui {
                ui.observe(&event);
            }
            self.apply_event(event);
        }
        if poll.lagged.is_some() {
            if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                self.status = core.status();
                self.queued_inputs = core
                    .queue()
                    .map_or(self.queued_inputs, |queue| queue.next_turn.len());
            }
        }
        if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
            let tasks = core.tasks();
            if self.tasks != tasks {
                self.tasks = tasks;
                self.task_selected = self.task_selected.min(self.tasks.len().saturating_sub(1));
                self.dirty = true;
            }
            let metrics = core.metrics();
            if self.metrics != metrics {
                self.metrics = metrics;
                self.dirty = true;
            }
            let selection = core.selection_view();
            if self.model_selection != selection {
                self.model_selection = selection;
                self.dirty = true;
            }
        }
        if let Some(receiver) = &self.provider_test_rx {
            match receiver.try_recv() {
                Ok((provider, Ok(view))) => {
                    self.provider_notice = Some(format!("{}: {}", provider, view.message));
                    self.provider_tests.insert(provider, view);
                    self.provider_test_rx = None;
                    self.dirty = true;
                }
                Ok((provider, Err(error))) => {
                    self.provider_notice =
                        Some(format!("{provider}: {} ({})", error.message, error.code));
                    self.provider_test_rx = None;
                    self.dirty = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.provider_test_rx = None;
                }
            }
        }
        had_events
    }

    /// Applies one pending-question transition. Returns whether a question was
    /// already pending, for the caller's notification decision.
    fn apply_pending_question(&mut self, question: Option<QuestionView>) -> bool {
        let had_question = self.pending_question.is_some();
        let previous_question = self
            .pending_question
            .as_ref()
            .map(|question| question.call_id.clone());
        self.pending_question = question;
        let fresh_question = self
            .pending_question
            .as_ref()
            .is_some_and(|question| previous_question.as_ref() != Some(&question.call_id));
        if fresh_question {
            self.push_notice_text(
                NoticeLevel::Warning,
                self.i18n.text("notice-question-waiting"),
            );
        }
        match &self.pending_question {
            Some(question) if fresh_question => {
                self.question_index = 0;
                self.question_selected =
                    question.questions.iter().map(|_| BTreeSet::new()).collect();
                self.question_answers = question.questions.iter().map(|_| None).collect();
                self.question_custom = question.questions.iter().map(|_| String::new()).collect();
                self.question_scroll = 0;
                self.question_scroll_max = 0;
                self.close_surface(Surface::ErrorDetails);
            }
            Some(_) => {}
            None => {
                self.question_index = 0;
                self.question_selected.clear();
                self.question_answers.clear();
                self.question_custom.clear();
                self.question_scroll = 0;
                self.question_scroll_max = 0;
            }
        }
        had_question
    }

    pub fn apply_event(&mut self, event: CoreEvent) {
        self.dirty = true;
        match event {
            CoreEvent::Conversation(view) => {
                let had_approval = self.pending_approval.is_some();
                let next_approval_id = view.pending_approval.as_ref().map(|approval| approval.id);
                let approval_changed =
                    next_approval_id.is_some() && next_approval_id != self.last_approval_id;
                self.messages = view.messages;
                self.note_message_count();
                self.status = view.status;
                // An event notice (session memory, lag) has no conversation
                // snapshot of its own; keep it until the next user action.
                if let Some(notice) = &view.last_error {
                    self.push_notice(NoticeLevel::Error, notice);
                }
                if view.last_error.is_some() {
                    self.error = view.last_error;
                    self.error_from_event = false;
                } else if !self.error_from_event {
                    self.error = None;
                    self.close_surface(Surface::ErrorDetails);
                }
                self.queued_inputs = view.queued_inputs;
                self.last_turn_end = view.last_turn_end;
                self.usage = view.usage;
                self.tool_cards = view.tool_cards;
                self.pending_approval = view.pending_approval;
                self.last_approval_id = next_approval_id;
                self.goal = view.goal.clone();
                if approval_changed {
                    self.approval_choice = 0;
                    self.approval_armed_at = now_ms().saturating_add(self.approval_arm_ms);
                    self.close_surface(Surface::ErrorDetails);
                    self.push_notice_text(
                        NoticeLevel::Warning,
                        self.i18n.text("notice-approval-required"),
                    );
                }
                let had_question = self.apply_pending_question(view.pending_question);
                self.observe_notifications(had_approval && !approval_changed, had_question);
                self.stream_text.clear();
                self.stream_reasoning.clear();
                self.tool_activity = pending_tool(&self.messages);
                self.transcript_dirty = true;
            }
            CoreEvent::Projections(snapshot) => {
                self.sync_projections(&snapshot);
                self.projections = Some(snapshot);
            }
            CoreEvent::Question(question) => {
                let had_question = self.apply_pending_question(question);
                self.observe_notifications(false, had_question);
                self.transcript_dirty = true;
            }
            CoreEvent::Session(_) => {}
            CoreEvent::Status(status) => {
                self.status = status;
                if status == AgentStatus::Idle {
                    self.clear_stream();
                    self.flush_later();
                }
            }
            CoreEvent::Error(notice) => {
                self.push_notice(NoticeLevel::Error, &notice);
                self.error = Some(notice);
                self.error_from_event = true;
                self.clear_stream();
            }
            CoreEvent::QueueChanged(count) => {
                self.queued_inputs = count;
                if self.surface_open(Surface::Activity) {
                    self.refresh_queue();
                }
            }
            CoreEvent::Stream(delta) => match delta {
                StreamDelta::Text(text) => self.stream_text.push_str(&text),
                StreamDelta::Reasoning(text) => self.stream_reasoning.push_str(&text),
                StreamDelta::ToolCall(name) => self.tool_activity = Some(name),
                StreamDelta::ToolProgress { tool, message, .. } => {
                    self.tool_activity = Some(format!("{tool}: {message}"));
                }
            },
            CoreEvent::Subagent(subagent) => {
                if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                    self.tasks = core.tasks();
                    self.task_selected = self.task_selected.min(self.tasks.len().saturating_sub(1));
                }
                if subagent.action == "started" || subagent.action == "progress" {
                    self.tool_activity = Some(format!(
                        "{}: {} ({})",
                        subagent.name, subagent.status, subagent.tool_uses
                    ));
                }
            }
        }
    }

    fn sync_projections(&mut self, snapshot: &ProjectionSnapshot) {
        self.todos = snapshot
            .values
            .get("todos")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        self.deliverables = snapshot
            .values
            .get("deliverables")
            .and_then(|value| value.get("deliveries"))
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        self.workspace_changes = snapshot
            .values
            .get("workspace_changes")
            .and_then(|value| value.get("turns"))
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        self.timeline = snapshot
            .values
            .get("lifecycle")
            .and_then(|value| value.get("entries"))
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        if self.timeline.is_empty() {
            self.timeline_selected = 0;
        } else {
            self.timeline_selected = self.timeline_selected.min(self.timeline.len() - 1);
        }
        if let Some(mode) = snapshot
            .values
            .get("permission")
            .and_then(|value| value.get("mode"))
            .and_then(serde_json::Value::as_str)
        {
            self.diagnostics.permission_mode = mode.to_string();
        }
    }

    fn palette_items(&self) -> Vec<(String, Action)> {
        let running = matches!(self.status, AgentStatus::Running | AgentStatus::Maintenance);
        let mut items = self
            .commands
            .visible_commands(running)
            .into_iter()
            .map(|command| {
                (
                    format!("/{}", command.name),
                    Action::RunCommand(command.name.clone()),
                )
            })
            .collect::<Vec<_>>();
        for action in crate::actions::ui_actions() {
            items.push((self.i18n.text(action.label_key), action.action.clone()));
        }
        items
    }

    /// Palette detail line: description plus the command's argument hint.
    #[must_use]
    pub fn command_hint(&self, name: &str) -> Option<String> {
        let command = self.commands.command(name)?;
        Some(match command.hint() {
            Some(hint) => format!("{}  {hint}", command.description),
            None => command.description.clone(),
        })
    }

    /// Detail line for a palette entry, command or action.
    #[must_use]
    pub fn hint_for(&self, action: &Action) -> Option<String> {
        if let Action::RunCommand(name) = action {
            return self.command_hint(name);
        }
        crate::actions::ui_actions()
            .iter()
            .find(|entry| entry.action == *action)
            .map(|entry| format!("{}  {}", self.i18n.text(entry.label_key), entry.shortcut))
    }

    pub fn filtered_palette(&self) -> Vec<(String, Action)> {
        let Some(palette) = &self.palette else {
            return Vec::new();
        };
        let filter = palette.filter.trim().to_lowercase();
        self.palette_items()
            .into_iter()
            .filter(|(label, _)| filter.is_empty() || label.to_lowercase().contains(&filter))
            .collect()
    }

    fn run_command(&mut self, name: &str) {
        match self.commands.parse(&format!("/{name}")) {
            ParsedCommand::Builtin { builtin, args } => self.run_builtin(builtin, &args),
            ParsedCommand::Cd(path) => self.change_directory(&path),
            ParsedCommand::AddDir(args) => self.add_directory(&args),
            ParsedCommand::Plan(args) => self.plan_command(&args),
            ParsedCommand::Goal(args) => self.run_goal_command(&args),
            ParsedCommand::Prompt(prompt) => {
                let command_name = name
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("command");
                if let Some(text) = self.invoke_prompt(command_name, prompt) {
                    self.submit_message_text(&format!("/{name}"), &text, QueuePriority::Next);
                }
            }
            ParsedCommand::Panel { panel, args } => self.run_panel(panel, &args),
            ParsedCommand::Skill {
                name,
                text,
                allowed_tools,
                model,
                effort,
                fork,
                agent,
            } => {
                if !self.invoke_skill(&name, &text, &allowed_tools, model, effort, fork, agent) {
                    self.submit_message_text(&format!("/{name}"), &text, QueuePriority::Next);
                }
            }
            ParsedCommand::McpPrompt {
                server,
                name,
                arguments,
            } => self.run_mcp_prompt(&server, &name, &arguments),
            ParsedCommand::Unknown(name) => {
                self.error = Some(Notice::new(
                    aox_api::ErrorCode::InvalidInput,
                    format!("unknown command: /{name}"),
                ));
            }
            ParsedCommand::None => {}
        }
    }

    fn run_mcp_prompt(&mut self, server: &str, name: &str, arguments: &str) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        match core.invoke_mcp_prompt(server, name, arguments) {
            Ok(()) => self.push_notice_text(
                NoticeLevel::Info,
                self.i18n
                    .text_args("mcp-prompt-submitted", &[("name", name)]),
            ),
            Err(error) => self.error = Some(error.notice()),
        }
    }

    fn invoke_prompt(
        &mut self,
        name: &str,
        prompt: aox_commands::PromptInvocation,
    ) -> Option<String> {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return None;
        };
        if prompt.fork {
            match core.fork_skill_with_options(
                name,
                &prompt.text,
                None,
                prompt.model,
                prompt.effort,
                &prompt.allowed_tools,
            ) {
                Ok(()) => self.push_notice_text(
                    NoticeLevel::Info,
                    self.i18n.text_args("skill-forked", &[("name", name)]),
                ),
                Err(error) => self.error = Some(error.notice()),
            }
            return None;
        }
        if !prompt.allowed_tools.is_empty() {
            if let Err(error) = core.grant_skill_turn_tools(prompt.allowed_tools) {
                self.error = Some(error.notice());
                return None;
            }
        }
        if prompt.model.is_some() || prompt.effort.is_some() {
            if let Err(error) = core.set_model_override(prompt.model, prompt.effort) {
                self.error = Some(error.notice());
                return None;
            }
        }
        Some(prompt.text)
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_skill(
        &mut self,
        name: &str,
        text: &str,
        allowed_tools: &[String],
        model: Option<String>,
        effort: Option<String>,
        fork: bool,
        agent: Option<String>,
    ) -> bool {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return true;
        };
        if fork {
            match core.fork_skill_with_options(name, text, agent, model, effort, allowed_tools) {
                Ok(()) => self.push_notice_text(
                    NoticeLevel::Info,
                    self.i18n.text_args("skill-forked", &[("name", name)]),
                ),
                Err(error) => self.error = Some(error.notice()),
            }
            return true;
        }
        if !allowed_tools.is_empty() {
            if let Err(error) = core.grant_skill_turn_tools(allowed_tools.to_vec()) {
                self.error = Some(error.notice());
                return true;
            }
        }
        if model.is_some() || effort.is_some() {
            if let Err(error) = core.set_model_override(model, effort) {
                self.error = Some(error.notice());
                return true;
            }
        }
        if let Err(error) = core.record_skill(name, text) {
            self.error = Some(error.notice());
            return true;
        }
        false
    }

    fn run_panel(&mut self, panel: Panel, args: &str) {
        match panel {
            Panel::Keybindings => self.open_surface(Surface::Help),
            Panel::Doctor => {
                self.close_surface(Surface::Help);
                self.open_surface(Surface::Diagnostics);
            }
            Panel::Theme => {
                let requested = args.trim().to_ascii_lowercase();
                self.theme = match requested.as_str() {
                    "dark" => Theme::Dark,
                    "light" => Theme::Light,
                    "mono" => Theme::Mono,
                    "contrast" | "high-contrast" => Theme::HighContrast,
                    "" => match self.theme {
                        Theme::Dark => Theme::Light,
                        Theme::Light => Theme::HighContrast,
                        Theme::HighContrast => Theme::Mono,
                        Theme::Mono => Theme::Dark,
                    },
                    other => {
                        self.error = Some(Notice::new(
                            aox_api::ErrorCode::InvalidInput,
                            format!("unknown theme: {other}"),
                        ));
                        return;
                    }
                };
                let name = match self.theme {
                    Theme::Dark => self.i18n.text("theme-dark"),
                    Theme::Light => self.i18n.text("theme-light"),
                    Theme::HighContrast => self.i18n.text("theme-contrast"),
                    Theme::Mono => self.i18n.text("theme-mono"),
                };
                self.info_panel = Some(InfoPanel::new(
                    self.i18n.text("panel-theme-title"),
                    vec![
                        self.i18n.text_args("panel-theme-name", &[("theme", &name)]),
                        self.i18n.text("panel-theme-hint"),
                    ],
                ));
            }
            Panel::Context => {
                let usage = self.i18n.text_args(
                    "diagnostics-usage-values",
                    &[
                        ("input", &self.usage.input_tokens.to_string()),
                        ("output", &self.usage.output_tokens.to_string()),
                        ("cache", &self.usage.cache_read_input_tokens.to_string()),
                    ],
                );
                let lines = vec![
                    format!(
                        "{}: {} / {}",
                        self.i18n.text("diagnostics-provider"),
                        self.diagnostics.provider,
                        self.diagnostics.model
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("diagnostics-session"),
                        self.diagnostics.session_id
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("panel-working-dir"),
                        self.working_directory
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("diagnostics-status"),
                        match self.status {
                            AgentStatus::Idle => self.i18n.text("status-idle"),
                            AgentStatus::Running => self.i18n.text("status-running"),
                            AgentStatus::Maintenance => self.i18n.text("status-maintenance"),
                            AgentStatus::Disposed => self.i18n.text("status-disposed"),
                        }
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("panel-messages"),
                        self.messages.len()
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("panel-tool-cards"),
                        self.tool_cards.len()
                    ),
                    format!("{}: {usage}", self.i18n.text("diagnostics-usage")),
                    format!(
                        "{}: {}",
                        self.i18n.text("diagnostics-queue"),
                        self.queued_inputs + self.later_count
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("panel-pending-approval"),
                        if self.pending_approval.is_some() {
                            self.i18n.text("panel-yes")
                        } else {
                            self.i18n.text("panel-no")
                        }
                    ),
                    self.i18n.text("panel-hint"),
                ];
                self.info_panel =
                    Some(InfoPanel::new(self.i18n.text("panel-context-title"), lines));
            }
            Panel::Cost => {
                let usage = self.i18n.text_args(
                    "diagnostics-usage-values",
                    &[
                        ("input", &self.usage.input_tokens.to_string()),
                        ("output", &self.usage.output_tokens.to_string()),
                        ("cache", &self.usage.cache_read_input_tokens.to_string()),
                    ],
                );
                let cost = if self.metrics.cost_known {
                    format!("USD {:.4}", self.metrics.cost_usd)
                } else {
                    self.i18n.text("panel-cost-unknown")
                };
                let cache = self.i18n.text_args(
                    "panel-cache-write-read",
                    &[
                        ("write", &self.metrics.cache_creation_tokens.to_string()),
                        ("read", &self.metrics.cache_read_tokens.to_string()),
                    ],
                );
                let auto = self.i18n.text_args(
                    "panel-auto",
                    &[
                        ("allowed", &self.metrics.auto_allowed.to_string()),
                        ("asked", &self.metrics.auto_asked.to_string()),
                        ("denied", &self.metrics.auto_denied.to_string()),
                    ],
                );
                let breaks = self.i18n.text_args(
                    "panel-cache-break",
                    &[
                        ("count", &self.metrics.cache_breaks.to_string()),
                        (
                            "reason",
                            self.metrics.last_cache_break.as_deref().unwrap_or("—"),
                        ),
                    ],
                );
                let sizes = self
                    .metrics
                    .token_histogram
                    .iter()
                    .map(|(bucket, count)| format!("{bucket}: {count}"))
                    .collect::<Vec<_>>()
                    .join(" · ");
                let latency = self.i18n.text_args(
                    "panel-latency",
                    &[
                        ("llm", &self.metrics.llm_ms.to_string()),
                        ("tool", &self.metrics.tool_ms.to_string()),
                        ("turn", &self.metrics.turn_ms.to_string()),
                    ],
                );
                let window = self
                    .metrics
                    .context_window
                    .map_or_else(|| "—".to_string(), |window| window.to_string());
                let percent = format!("{:.1}", self.metrics.context_percent);
                let context = self.i18n.text_args(
                    "panel-context",
                    &[
                        ("used", &self.metrics.context_tokens.to_string()),
                        ("window", &window),
                        ("percent", &percent),
                    ],
                );
                let lines = vec![
                    format!("{}: {usage}", self.i18n.text("diagnostics-usage")),
                    format!("{}: {cost}", self.i18n.text("panel-cost-estimate")),
                    format!(
                        "{}: {} / {}",
                        self.i18n.text("panel-turns"),
                        self.metrics.turns_started,
                        self.metrics.turns_completed
                    ),
                    cache,
                    auto,
                    breaks,
                    latency,
                    context,
                    format!("{}: {sizes}", self.i18n.text("panel-token-sizes")),
                    format!("{}: {}", self.i18n.text("panel-steps"), self.metrics.steps),
                    format!(
                        "{}: {} / {}",
                        self.i18n.text("panel-tool-calls"),
                        self.metrics.tool_calls,
                        self.metrics.tool_failures
                    ),
                    format!(
                        "{}: {} / {} / {}",
                        self.i18n.text("panel-approvals"),
                        self.metrics.approvals_asked,
                        self.metrics.approvals_allowed,
                        self.metrics.approvals_denied
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("panel-compactions"),
                        self.metrics.compactions
                    ),
                    format!(
                        "{}: {}",
                        self.i18n.text("panel-errors"),
                        self.metrics.errors
                    ),
                    self.i18n.text("panel-hint"),
                ];
                self.info_panel = Some(InfoPanel::new(self.i18n.text("panel-cost-title"), lines));
            }
            Panel::Diff => {
                let mut lines = Vec::new();
                for summary in self.workspace_changes.iter().rev().take(5) {
                    lines.push(format!(
                        "{} {} (+{} / -{})",
                        self.i18n.text("panel-turn"),
                        summary.turn,
                        summary.added,
                        summary.deleted
                    ));
                    for file in summary.files.iter().take(40) {
                        lines.push(self.i18n.text_args(
                            "panel-changes-line",
                            &[
                                ("path", &file.display),
                                ("added", &file.added.to_string()),
                                ("deleted", &file.deleted.to_string()),
                            ],
                        ));
                    }
                }
                if lines.is_empty() {
                    lines.push(self.i18n.text("panel-no-changes"));
                }
                lines.push(self.i18n.text("panel-hint"));
                self.info_panel = Some(InfoPanel::new(self.i18n.text("panel-diff-title"), lines));
            }
            Panel::Export => {
                let mut text = format!(
                    "# AOX transcript\n\nSession: {}\nWorkspace: {}\n\n",
                    self.diagnostics.session_id, self.diagnostics.workspace
                );
                for message in self.messages.iter() {
                    let role = match message.role {
                        MessageRole::System | MessageRole::Developer => "System",
                        MessageRole::User => "User",
                        MessageRole::Assistant => "Assistant",
                        MessageRole::Tool => "Tool result",
                    };
                    if message.text().trim().is_empty() {
                        continue;
                    }
                    text.push_str(&format!("## {role}\n\n{}\n\n", message.text()));
                }
                let root = if self.diagnostics.session_root.is_empty() {
                    self.session_root
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_default()
                } else {
                    self.diagnostics.session_root.clone()
                };
                let result = if root.is_empty() {
                    Err("the session directory is unknown".to_string())
                } else {
                    let path = PathBuf::from(root)
                        .join(format!("export-{}.md", self.diagnostics.session_id));
                    std::fs::write(&path, &text)
                        .map(|()| path.display().to_string())
                        .map_err(|error| error.to_string())
                };
                let lines = match result {
                    Ok(path) => vec![self.i18n.text_args(
                        "panel-exported",
                        &[("count", &self.messages.len().to_string()), ("path", &path)],
                    )],
                    Err(error) => vec![self
                        .i18n
                        .text_args("panel-export-failed", &[("error", &error)])],
                };
                self.info_panel = Some(InfoPanel::new(self.i18n.text("panel-export-title"), lines));
            }
        }
    }

    fn run_builtin(&mut self, builtin: Builtin, args: &str) {
        match builtin {
            Builtin::New => self.switch_to = Some(None),
            Builtin::Cd => self.change_directory(args),
            Builtin::AddDir => self.add_directory(args),
            Builtin::Sessions => {
                self.close_surface(Surface::Help);
                self.open_sessions();
            }
            Builtin::Model => self.model_command(args),
            Builtin::Settings => self.open_settings(),
            Builtin::Permissions => self.permissions_command(args),
            Builtin::Plan => self.plan_command(args),
            Builtin::Goal => self.run_goal_command(args),
            Builtin::Diagnostics => {
                self.close_surface(Surface::Help);
                self.open_surface(Surface::Diagnostics);
                self.diagnostics_notice = None;
            }
            Builtin::Providers => self.open_providers(),
            Builtin::Plugin => self.open_extensions(ExtensionTab::Plugins),
            Builtin::Mcp => self.open_extensions(ExtensionTab::Mcp),
            Builtin::Discover => self.open_extensions(ExtensionTab::Market),
            Builtin::Compact => self.compact_command(args),
            Builtin::Rewind => self.rewind_files(),
            Builtin::Help => self.toggle_surface(Surface::Help),
            Builtin::Cancel => self.cancel_turn(),
            Builtin::Quit => self.should_quit = true,
        }
    }

    fn model_command(&mut self, args: &str) {
        let args = args.trim();
        if args.is_empty() {
            self.open_model_picker();
            return;
        }
        let Some(ui) = &mut self.ui else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let Some(core) = ui.core() else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        self.catalog = core.provider_catalog();
        let tokens = args.split_whitespace().collect::<Vec<_>>();
        let selection = self.catalog.as_ref().and_then(|catalog| {
            let active_provider = self
                .model_selection
                .selected
                .as_ref()
                .map(|record| record.provider_id.as_str());
            resolve_model_tokens(catalog, active_provider, &tokens)
        });
        let selection = match selection {
            Some(selection) => selection,
            None if self.catalog.is_some() => {
                self.error = Some(Notice::new(
                    aox_api::ErrorCode::InvalidInput,
                    format!("unknown model: {args}"),
                ));
                return;
            }
            None => ModelSelection {
                provider: String::new(),
                model: tokens[0].to_string(),
                reasoning_effort: tokens.get(1).map(|effort| (*effort).to_string()),
            },
        };
        match ui.dispatch(UiIntent::SelectModel {
            selection,
            scope: SelectionScope::Session,
        }) {
            Ok(outcome) => {
                if let Some(view) = outcome.selection {
                    self.model_selection = view;
                }
                if !self.model_selection.pending {
                    self.error = None;
                }
            }
            Err(error) => self.error = Some(error.notice()),
        }
    }

    fn permissions_command(&mut self, args: &str) {
        let args = args.trim();
        if args.is_empty() {
            self.open_settings();
            if let Some(view) = &self.settings_view {
                if let Some(index) = view
                    .settings
                    .iter()
                    .position(|setting| setting.key == "permissions.mode")
                {
                    self.settings_selected = index + 2;
                }
            }
            return;
        }
        let Some(mode) = PermissionMode::parse(args) else {
            self.error = Some(Notice::new(
                aox_api::ErrorCode::InvalidInput,
                format!("unknown permission mode: {args}"),
            ));
            return;
        };
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let result = if mode == PermissionMode::BypassPermissions && !core.bypass_acknowledged() {
            if self.pending_bypass.as_deref() != Some("bypass_permissions") {
                self.pending_bypass = Some("bypass_permissions".to_string());
                self.push_notice_text(
                    NoticeLevel::Warning,
                    self.i18n.text("settings-bypass-confirm"),
                );
                return;
            }
            self.pending_bypass = None;
            core.try_set_permission_mode_acknowledged(mode, true)
        } else {
            self.pending_bypass = None;
            core.try_set_permission_mode(mode)
        };
        match result {
            Ok(()) => {
                self.diagnostics.permission_mode = mode.as_str().to_string();
                self.refresh_settings();
                self.push_notice_text(
                    NoticeLevel::Success,
                    format!(
                        "{}: {}",
                        self.i18n.text("settings-permission"),
                        mode.as_str()
                    ),
                );
            }
            Err(error) => {
                let notice = error.notice();
                self.push_notice(NoticeLevel::Error, &notice);
                self.error = Some(notice);
            }
        }
    }

    fn cycle_permission_mode(&mut self) {
        const ORDER: &[PermissionMode] = &[
            PermissionMode::Auto,
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::Plan,
            PermissionMode::DontAsk,
            PermissionMode::BypassPermissions,
        ];
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let current = core.permission_mode();
        let start = ORDER.iter().position(|mode| *mode == current).unwrap_or(0);
        let next = (1..=ORDER.len())
            .map(|offset| ORDER[(start + offset) % ORDER.len()])
            .find(|candidate| {
                *candidate != current
                    && core.mode_allowed(*candidate)
                    && (*candidate != PermissionMode::BypassPermissions
                        || core.bypass_acknowledged())
            });
        let Some(next_mode) = next else {
            return;
        };
        match core.try_set_permission_mode(next_mode) {
            Ok(()) => {
                self.diagnostics.permission_mode = next_mode.as_str().to_string();
                self.refresh_settings();
                self.push_notice_text(
                    NoticeLevel::Info,
                    format!(
                        "{}: {}",
                        self.i18n.text("settings-permission"),
                        next_mode.as_str()
                    ),
                );
            }
            Err(error) => {
                let notice = error.notice();
                self.push_notice(NoticeLevel::Error, &notice);
                self.error = Some(notice);
            }
        }
    }

    fn compact_command(&mut self, args: &str) {
        self.close_surface(Surface::Help);
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        match core.compact() {
            Ok(()) => {
                let focus = args.trim();
                let message = if focus.is_empty() {
                    self.i18n.text("compact-requested")
                } else {
                    self.i18n
                        .text_args("compact-requested-focus", &[("focus", focus)])
                };
                self.push_notice_text(NoticeLevel::Info, message);
            }
            Err(error) => {
                self.error = Some(error.notice());
            }
        }
    }

    fn rewind_files(&mut self) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        match core.rewind_last_turn() {
            Ok(count) => self.push_notice_text(
                NoticeLevel::Success,
                self.i18n
                    .text_args("rewind-done", &[("count", &count.to_string())]),
            ),
            Err(error) => self.push_notice_text(
                NoticeLevel::Error,
                self.i18n
                    .text_args("rewind-failed", &[("error", &error.to_string())]),
            ),
        }
    }

    fn plan_command(&mut self, args: &str) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let args = args.trim();
        if args.eq_ignore_ascii_case("off") {
            let mode = core.leave_plan_mode();
            self.diagnostics.permission_mode = mode.as_str().to_string();
            return;
        }
        match core.try_set_permission_mode(PermissionMode::Plan) {
            Ok(()) => {
                self.diagnostics.permission_mode = PermissionMode::Plan.as_str().to_string();
                self.refresh_settings();
            }
            Err(error) => {
                let notice = error.notice();
                self.push_notice(NoticeLevel::Error, &notice);
                self.error = Some(notice);
            }
        }
    }

    fn run_goal_command(&mut self, args: &str) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let command = match aox_api::parse_goal_command(args) {
            Ok(command) => command,
            Err(message) => {
                self.error = Some(Notice::new(aox_api::ErrorCode::InvalidInput, message));
                return;
            }
        };
        match core.goal_command(command) {
            Ok(view) => {
                self.goal = view;
                self.goal_notice = Some(self.goal_notice_text());
            }
            Err(error) => self.error = Some(Notice::new(error.code, error.message)),
        }
    }

    fn goal_notice_text(&self) -> String {
        match &self.goal {
            None => format!(
                "{}
{}",
                self.i18n.text("goal-none"),
                self.i18n.text("goal-usage")
            ),
            Some(goal) => {
                let mut text = self.i18n.text_args(
                    "goal-status",
                    &[
                        ("phase", goal.phase.as_str()),
                        ("rounds", &goal.rounds_started.to_string()),
                        ("max", &goal.max_goal_rounds.to_string()),
                        ("activation", goal.activation.as_str()),
                    ],
                );
                if let Some(reason) = &goal.blocked_reason {
                    text.push('\n');
                    text.push_str(&self.i18n.text_args(
                        "goal-blocker",
                        &[("code", &reason.code), ("message", &reason.message)],
                    ));
                }
                text
            }
        }
    }

    fn change_directory(&mut self, args: &str) {
        let (trust, input) = parse_directory_args(args);
        if input.is_empty() {
            self.open_directory_picker(DirectoryPurpose::WorkingDirectory, trust);
            return;
        }
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let result = if trust {
            core.set_working_directory_trusted(input)
        } else {
            core.set_working_directory(input)
        };
        match result {
            Ok(cwd) => {
                self.working_directory = cwd.clone();
                self.mention_cache = None;
                self.request_mention_scan(&cwd);
                self.error = None;
            }
            Err(error) => self.error = Some(error.notice()),
        }
    }

    fn add_directory(&mut self, args: &str) {
        let (trust, input) = parse_directory_args(args);
        if input.is_empty() {
            self.open_directory_picker(DirectoryPurpose::AdditionalRoot, trust);
            return;
        }
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let mut roots = core
            .additional_directories()
            .into_iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        roots.push(PathBuf::from(input));
        let result = if trust {
            core.set_additional_directories_trusted(&roots)
        } else {
            core.set_additional_directories(&roots)
        };
        match result {
            Ok(_) => self.error = None,
            Err(error) => self.error = Some(error.notice()),
        }
    }

    fn open_directory_picker(&mut self, purpose: DirectoryPurpose, trust: bool) {
        let start = if self.working_directory.is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            PathBuf::from(&self.working_directory)
        };
        self.directory_picker = Some(DirectoryPicker::new(start, purpose, trust));
    }

    fn handle_directory_picker_action(&mut self, action: Action) {
        let Some(picker) = &mut self.directory_picker else {
            return;
        };
        match action {
            Action::Up => picker.selected = picker.selected.saturating_sub(1),
            Action::Down => {
                picker.selected = (picker.selected + 1).min(picker.entries.len());
            }
            Action::Submit => {
                let target = if picker.selected == 0 {
                    picker.current.parent().map(Path::to_path_buf)
                } else {
                    picker.entries.get(picker.selected - 1).cloned()
                };
                if let Some(target) = target {
                    picker.move_to(target);
                }
            }
            Action::Backspace => {
                if let Some(parent) = picker.current.parent().map(Path::to_path_buf) {
                    picker.move_to(parent);
                }
            }
            Action::Escape | Action::CloseHelp => self.directory_picker = None,
            Action::Char(' ') => {
                let path = picker.current.clone();
                let trust = picker.trust;
                let purpose = picker.purpose;
                self.directory_picker = None;
                self.apply_directory(&path, trust, purpose);
            }
            _ => {}
        }
    }

    fn apply_directory(&mut self, path: &Path, trust: bool, purpose: DirectoryPurpose) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        match purpose {
            DirectoryPurpose::WorkingDirectory => {
                let result = if trust {
                    core.set_working_directory_trusted(path)
                } else {
                    core.set_working_directory(path)
                };
                match result {
                    Ok(cwd) => {
                        self.working_directory = cwd.clone();
                        self.mention_cache = None;
                        self.request_mention_scan(&cwd);
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.notice()),
                }
            }
            DirectoryPurpose::AdditionalRoot => {
                let mut roots = core
                    .additional_directories()
                    .into_iter()
                    .map(PathBuf::from)
                    .collect::<Vec<_>>();
                roots.push(path.to_path_buf());
                let result = if trust {
                    core.set_additional_directories_trusted(&roots)
                } else {
                    core.set_additional_directories(&roots)
                };
                match result {
                    Ok(_) => self.error = None,
                    Err(error) => self.error = Some(error.notice()),
                }
            }
        }
    }

    fn handle_palette_action(&mut self, action: Action) {
        match action {
            Action::Up => {
                if let Some(palette) = &mut self.palette {
                    palette.selected = palette.selected.saturating_sub(1);
                }
            }
            Action::Down => {
                let count = self.filtered_palette().len();
                if let Some(palette) = &mut self.palette {
                    palette.selected = (palette.selected + 1).min(count.saturating_sub(1));
                }
            }
            Action::Submit => {
                let selected = self.palette.as_ref().map_or(0, |palette| palette.selected);
                let items = self.filtered_palette();
                if let Some((_, action)) = items.get(selected).cloned() {
                    self.palette = None;
                    self.handle_action(action);
                }
            }
            Action::Char(character) => {
                if let Some(palette) = &mut self.palette {
                    palette.filter.push(character);
                    palette.selected = 0;
                }
            }
            Action::Paste(text) => {
                let text = sanitize_filter(&text);
                if let Some(palette) = &mut self.palette {
                    palette.filter.push_str(&text);
                    palette.selected = 0;
                }
            }
            Action::Backspace => {
                if let Some(palette) = &mut self.palette {
                    palette.filter.pop();
                    palette.selected = 0;
                }
            }
            Action::Escape | Action::CloseHelp => self.palette = None,
            Action::Cancel => {
                self.cancel_turn();
                self.palette = None;
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    pub fn open_settings(&mut self) {
        self.close_surface(Surface::Help);
        self.open_surface(Surface::Settings);
        self.settings_selected = 0;
        self.settings_edit = None;
        self.settings_notice = None;
        self.close_surface(Surface::Diagnostics);
        self.close_surface(Surface::Activity);
        self.close_surface(Surface::Activity);
        self.refresh_settings();
    }

    fn refresh_settings(&mut self) {
        self.settings_view = self.ui.as_ref().and_then(UiController::settings_view);
        let count = self.settings_row_count();
        self.settings_selected = self.settings_selected.min(count.saturating_sub(1));
    }

    #[must_use]
    pub fn settings_row_count(&self) -> usize {
        2 + self
            .settings_view
            .as_ref()
            .map_or(0, |view| view.settings.len())
    }

    #[must_use]
    pub fn settings_option(&self, index: usize) -> Option<&aox_api::SettingView> {
        index
            .checked_sub(2)
            .and_then(|index| self.settings_view.as_ref()?.settings.get(index))
    }

    fn handle_settings_action(&mut self, action: Action) {
        if let Some(input) = &mut self.settings_edit {
            match action {
                Action::Char(character) => input.push(character),
                Action::Paste(text) => input.push_str(&sanitize_filter(&text)),
                Action::Backspace => {
                    input.pop();
                }
                Action::Submit => self.apply_settings_edit(),
                Action::Escape | Action::CloseHelp => self.settings_edit = None,
                Action::Quit => self.should_quit = true,
                Action::Cancel => {
                    self.settings_edit = None;
                    self.cancel_turn();
                }
                _ => {}
            }
            return;
        }
        match action {
            Action::Up => self.settings_selected = self.settings_selected.saturating_sub(1),
            Action::Down => {
                self.settings_selected =
                    (self.settings_selected + 1).min(self.settings_row_count().saturating_sub(1));
            }
            Action::Submit => self.activate_settings_row(),
            Action::Char('l') | Action::Char('L') => self.toggle_locale_and_save(),
            Action::Char('r') | Action::Char('R') => self.revoke_workspace_trust(),
            Action::Escape | Action::CloseHelp => self.close_surface(Surface::Settings),
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Settings);
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn activate_settings_row(&mut self) {
        match self.settings_selected {
            0 => {
                self.close_surface(Surface::Settings);
                self.open_model_picker();
            }
            1 => {
                self.close_surface(Surface::Settings);
                self.open_providers();
            }
            index => {
                let Some(setting) = self.settings_option(index).cloned() else {
                    return;
                };
                match setting.kind {
                    aox_config::options::SettingKind::Bool => {
                        let enabled = matches!(setting.value, aox_api::SettingValue::Bool(true));
                        self.apply_setting(&setting.key, aox_api::SettingValue::Bool(!enabled));
                    }
                    aox_config::options::SettingKind::Enum => {
                        let current = match &setting.value {
                            aox_api::SettingValue::Enum(value) => value.clone(),
                            _ => setting.choices.first().cloned().unwrap_or_default(),
                        };
                        let next = setting
                            .choices
                            .iter()
                            .position(|choice| choice == &current)
                            .map_or(0, |position| (position + 1) % setting.choices.len());
                        if let Some(choice) = setting.choices.get(next).cloned() {
                            if setting.key == "permissions.mode"
                                && choice.eq_ignore_ascii_case("bypass_permissions")
                            {
                                if self.pending_bypass.as_deref() != Some(choice.as_str()) {
                                    self.pending_bypass = Some(choice);
                                    self.settings_notice =
                                        Some(self.i18n.text("settings-bypass-confirm"));
                                    return;
                                }
                                self.pending_bypass = None;
                                self.apply_setting_with_bypass_ack(
                                    &setting.key,
                                    aox_api::SettingValue::Enum(choice),
                                    true,
                                );
                                return;
                            }
                            self.pending_bypass = None;
                            self.apply_setting(&setting.key, aox_api::SettingValue::Enum(choice));
                        }
                    }
                    _ => {
                        self.settings_edit = Some(setting_value_label(&setting.value));
                        self.settings_notice = None;
                    }
                }
            }
        }
    }

    fn apply_settings_edit(&mut self) {
        let Some(input) = self.settings_edit.take() else {
            return;
        };
        let Some(setting) = self.settings_option(self.settings_selected).cloned() else {
            return;
        };
        let bypass_confirmed = setting.key == "permissions.mode"
            && input.trim().eq_ignore_ascii_case("bypass_permissions");
        if bypass_confirmed && self.pending_bypass.as_deref() != Some(input.trim()) {
            self.pending_bypass = Some(input.trim().to_string());
            self.settings_notice = Some(self.i18n.text("settings-bypass-confirm"));
            self.settings_edit = Some(input);
            return;
        }
        self.pending_bypass = None;
        let value = match setting.kind {
            aox_config::options::SettingKind::Integer => match input.trim().parse::<i64>() {
                Ok(value) => aox_api::SettingValue::Integer(value),
                Err(_) => {
                    self.settings_notice = Some("expected an integer".to_string());
                    self.settings_edit = Some(input);
                    return;
                }
            },
            aox_config::options::SettingKind::Bool => match parse_bool(&input) {
                Some(value) => aox_api::SettingValue::Bool(value),
                None => {
                    self.settings_notice = Some("expected on or off".to_string());
                    self.settings_edit = Some(input);
                    return;
                }
            },
            aox_config::options::SettingKind::Enum => {
                let input = input.trim().to_string();
                if !setting.choices.iter().any(|choice| choice == &input) {
                    self.settings_notice = Some("unknown choice".to_string());
                    self.settings_edit = Some(input);
                    return;
                }
                aox_api::SettingValue::Enum(input)
            }
            aox_config::options::SettingKind::Text => aox_api::SettingValue::Text(input),
        };
        self.settings_edit = None;
        self.apply_setting_with_bypass_ack(&setting.key, value, bypass_confirmed);
    }

    fn apply_setting(&mut self, key: &str, value: aox_api::SettingValue) {
        self.apply_setting_with_bypass_ack(key, value, false);
    }

    fn apply_setting_with_bypass_ack(
        &mut self,
        key: &str,
        value: aox_api::SettingValue,
        bypass_acknowledged: bool,
    ) {
        let result = self.ui.as_ref().map_or_else(
            || Err(aox_api::SettingsError::Closed),
            |ui| ui.update_setting_with_bypass_ack(key, value, bypass_acknowledged),
        );
        match result {
            Ok(view) => {
                let is_live = view
                    .settings
                    .iter()
                    .find(|setting| setting.key == key)
                    .is_some_and(|setting| setting.hot == aox_config::options::SettingHot::Live);
                self.settings_view = Some(view);
                if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                    self.diagnostics.permission_mode = core.permission_mode().as_str().to_string();
                }
                let notice_key =
                    if key == "permissions.mode" || key == "permissions.bypass.acknowledged" {
                        "settings-saved-persisted"
                    } else if is_live {
                        "settings-saved-live"
                    } else {
                        "settings-saved"
                    };
                self.settings_notice = Some(self.i18n.text(notice_key));
                self.settings_edit = None;
            }
            Err(error) => {
                self.settings_notice = Some(error.to_string());
            }
        }
        self.dirty = true;
    }

    fn toggle_locale_and_save(&mut self) {
        let next = match self.i18n.locale() {
            aox_i18n::Locale::EnUs => aox_i18n::Locale::ZhCn,
            aox_i18n::Locale::ZhCn => aox_i18n::Locale::EnUs,
            aox_i18n::Locale::Pseudo => aox_i18n::Locale::EnUs,
        };
        match self.i18n.set_locale(next) {
            Ok(()) => {
                self.transcript_dirty = true;
                let patch = aox_config::UserSettingsPatch {
                    locale: Some(next.as_str().to_string()),
                    ..aox_config::UserSettingsPatch::default()
                };
                if let Some(path) = aox_config::default_user_config_path() {
                    if let Err(error) = aox_config::update_user_config(&path, &patch) {
                        self.error = Some(Notice::new(
                            aox_api::ErrorCode::CoreConfig,
                            error.to_string(),
                        ));
                    }
                }
            }
            Err(error) => {
                self.error = Some(Notice::new(aox_api::ErrorCode::Locale, error.to_string()));
            }
        }
    }

    fn revoke_workspace_trust(&mut self) {
        if !self.diagnostics.workspace_trusted {
            self.settings_notice = Some(self.i18n.text("settings-no-trust"));
            return;
        }
        let workspace = std::path::PathBuf::from(&self.diagnostics.workspace);
        match aox_api::trust::default_trust_store() {
            Some(store) => match store.revoke(&workspace) {
                Ok(()) => {
                    self.diagnostics.workspace_trusted = false;
                    self.settings_notice = Some(self.i18n.text("settings-trust-revoked"));
                }
                Err(error) => {
                    self.error = Some(error.notice());
                }
            },
            None => {
                self.error = Some(Notice::new(
                    aox_api::ErrorCode::CoreConfig,
                    "no home directory for the trust store",
                ));
            }
        }
    }

    fn handle_info_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp => {
                self.close_surface(Surface::Settings);
                self.close_surface(Surface::Diagnostics);
            }
            Action::Char('l') | Action::Char('L') if self.surface_open(Surface::Settings) => {
                let next = match self.i18n.locale() {
                    aox_i18n::Locale::EnUs => aox_i18n::Locale::ZhCn,
                    aox_i18n::Locale::ZhCn => aox_i18n::Locale::EnUs,
                    aox_i18n::Locale::Pseudo => aox_i18n::Locale::EnUs,
                };
                match self.i18n.set_locale(next) {
                    Ok(()) => self.transcript_dirty = true,
                    Err(error) => {
                        self.error =
                            Some(Notice::new(aox_api::ErrorCode::Locale, error.to_string()));
                    }
                }
            }
            Action::Char('r') | Action::Char('R') if self.surface_open(Surface::Diagnostics) => {
                self.reload_policy();
            }
            Action::Char('x') | Action::Char('X') if self.surface_open(Surface::Diagnostics) => {
                self.export_diagnostics();
            }
            Action::Quit => self.should_quit = true,
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Settings);
                self.close_surface(Surface::Diagnostics);
            }
            _ => {}
        }
    }

    fn export_diagnostics(&mut self) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let root = &self.diagnostics.session_root;
        if root.is_empty() {
            self.error = Some(Notice::plain(aox_api::ErrorCode::SessionRoot));
            return;
        }
        let path = std::path::Path::new(root).join("diagnostics-export.json");
        match std::fs::write(&path, core.export_diagnostics()) {
            Ok(()) => {
                self.diagnostics_notice = Some(path.display().to_string());
            }
            Err(error) => {
                self.error = Some(Notice::new(
                    aox_api::ErrorCode::TerminalIo,
                    error.to_string(),
                ));
            }
        }
    }

    fn reload_policy(&mut self) {
        let result = self.ui.as_mut().map(UiController::reload_policy);
        match result {
            Some(Ok(())) => {
                if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                    self.diagnostics = core.diagnostics();
                }
            }
            Some(Err(error)) => self.error = Some(error.notice()),
            None => self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable)),
        }
    }

    fn refresh_schedules(&mut self) {
        let service = self
            .ui
            .as_ref()
            .and_then(UiController::core)
            .map(|core| core.schedule());
        self.schedules = service
            .as_ref()
            .map_or_else(Vec::new, |service| service.list());
        self.schedule_error = service.as_ref().and_then(|service| service.last_error());
        self.schedule_selected = self
            .schedule_selected
            .min(self.schedules.len().saturating_sub(1));
    }

    fn handle_activity_action(&mut self, action: Action) {
        let editing = self.queue_edit.is_some() || self.task_steer_edit.is_some();
        if !editing {
            match &action {
                Action::TabNext => {
                    self.open_activity(self.activity_tab.next());
                    return;
                }
                Action::TabPrev => {
                    self.open_activity(self.activity_tab.prev());
                    return;
                }
                Action::Char(character @ '1'..='5') => {
                    if let Some(tab) = ActivityTab::from_index(*character as usize - '1' as usize) {
                        self.open_activity(tab);
                        return;
                    }
                }
                _ => {}
            }
        }
        if matches!(action, Action::Escape | Action::CloseHelp)
            && !editing
            && !(self.activity_tab == ActivityTab::Tasks && self.task_inspect)
        {
            self.close_surface(Surface::Activity);
            return;
        }
        match self.activity_tab {
            ActivityTab::Tasks => self.handle_tasks_action(action),
            ActivityTab::Jobs => self.handle_jobs_action(action),
            ActivityTab::Schedules => self.handle_schedule_action(action),
            ActivityTab::Queue => self.handle_queue_action(action),
            ActivityTab::Timeline => self.handle_timeline_action(action),
        }
    }

    fn handle_extensions_action(&mut self, action: Action) {
        if self.plugin_input.is_none() {
            match &action {
                Action::TabNext => {
                    self.open_extensions(self.extension_tab.next());
                    return;
                }
                Action::TabPrev => {
                    self.open_extensions(self.extension_tab.prev());
                    return;
                }
                Action::Char(character @ '1'..='3') => {
                    if let Some(tab) = ExtensionTab::from_index(*character as usize - '1' as usize)
                    {
                        self.open_extensions(tab);
                        return;
                    }
                }
                _ => {}
            }
        }
        if self.plugin_input.is_some() {
            self.handle_plugins_action(action);
            return;
        }
        if matches!(action, Action::Escape | Action::CloseHelp) {
            self.close_surface(Surface::Extensions);
            return;
        }
        match self.extension_tab {
            ExtensionTab::Mcp => self.handle_mcp_action(action),
            ExtensionTab::Plugins => self.handle_plugins_action(action),
            ExtensionTab::Market => self.handle_discover_action(action),
        }
    }

    fn handle_notifications_action(&mut self, action: Action) {
        match action {
            Action::Up => {
                self.notice_selected = self.notice_selected.saturating_sub(1);
            }
            Action::Down => {
                if !self.notices.is_empty() {
                    self.notice_selected =
                        (self.notice_selected + 1).min(self.notices.items().len() - 1);
                }
            }
            Action::Char('x') | Action::Char('X') if !self.notices.items().is_empty() => {
                let ids = self
                    .notices
                    .items()
                    .iter()
                    .map(|item| item.id)
                    .collect::<Vec<_>>();
                if let Some(id) = ids.get(self.notice_selected).copied() {
                    self.notices.dismiss(id);
                }
                self.notice_selected = self
                    .notice_selected
                    .min(self.notices.items().len().saturating_sub(1));
            }
            Action::Char('c') if !self.notices.is_empty() => {
                self.notices.dismiss_all();
                self.notice_selected = 0;
            }
            Action::Escape | Action::CloseHelp => {
                self.close_surface(Surface::Notifications);
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn handle_confirm_action(&mut self, action: Action) {
        match action {
            Action::Submit | Action::Char('y') | Action::Char('Y') | Action::ApprovalAllowOnce => {
                self.accept_confirm()
            }
            Action::Escape
            | Action::CloseHelp
            | Action::Char('n')
            | Action::Char('N')
            | Action::Cancel
            | Action::ApprovalDeny => self.confirm = None,
            Action::Quit => self.should_quit = true,
            _ => {}
        }
        self.dirty = true;
    }

    fn accept_confirm(&mut self) {
        let Some(confirm) = self.confirm.take() else {
            return;
        };
        match confirm.confirm.id.as_str() {
            "job.kill" => {
                let Some(id) = confirm
                    .context
                    .as_deref()
                    .and_then(|value| value.parse::<aox_api::JobId>().ok())
                else {
                    return;
                };
                if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                    let _ = core
                        .jobs()
                        .kill(id, Some("stopped from the activity panel"));
                }
                self.activity_tab = ActivityTab::Jobs;
                self.refresh_jobs();
            }
            "provider.remove" => {
                let Some(id) = confirm.context.as_deref() else {
                    return;
                };
                let unavailable = self.i18n.text("error-core-unavailable");
                let result = self.ui.as_ref().and_then(UiController::core).map_or_else(
                    || Err(unavailable),
                    |core| {
                        core.remove_provider_config(id)
                            .map_err(|error| error.message)
                    },
                );
                match result {
                    Ok(()) => {
                        self.provider_notice = Some(self.i18n.text("providers-removed"));
                        self.reload_providers();
                    }
                    Err(message) => self.provider_notice = Some(message),
                }
            }
            "schedule.delete" => {
                let Some(context) = confirm.context.as_deref() else {
                    return;
                };
                let (id, updated) = context.split_once('|').unwrap_or((context, ""));
                let Ok(id) = id.parse::<aox_api::ScheduleId>() else {
                    return;
                };
                let updated = updated.parse::<i64>().ok();
                if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                    match core.schedule().delete(id, updated) {
                        Ok(()) => {
                            self.schedule_notice = Some(self.i18n.text("schedule-deleted"));
                        }
                        Err(error) => self.schedule_error = Some(error.to_string()),
                    }
                }
                self.activity_tab = ActivityTab::Schedules;
                self.refresh_schedules();
            }
            _ => {}
        }
    }

    fn handle_schedule_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp | Action::ScheduleOpen => {
                self.close_surface(Surface::Activity);
            }
            Action::Up => {
                self.schedule_selected = self.schedule_selected.saturating_sub(1);
            }
            Action::Down => {
                if !self.schedules.is_empty() {
                    self.schedule_selected =
                        (self.schedule_selected + 1).min(self.schedules.len() - 1);
                }
            }
            Action::Char('p') => {
                if let (Some(core), Some(task)) = (
                    self.ui.as_ref().and_then(UiController::core),
                    self.schedules.get(self.schedule_selected),
                ) {
                    let active = task.status != aox_api::ScheduleStatus::Active;
                    match core
                        .schedule()
                        .set_active(task.id, active, Some(task.updated_at_ms))
                    {
                        Ok(_) => {
                            self.schedule_notice =
                                Some(if active { "resumed" } else { "paused" }.to_string())
                        }
                        Err(error) => self.schedule_notice = Some(error.to_string()),
                    }
                    self.refresh_schedules();
                }
            }
            Action::Char('r') => {
                if let (Some(core), Some(task)) = (
                    self.ui.as_ref().and_then(UiController::core),
                    self.schedules.get(self.schedule_selected),
                ) {
                    match core.schedule().run_now(task.id) {
                        Ok(_) => self.schedule_notice = Some("delivery requested".to_string()),
                        Err(error) => self.schedule_notice = Some(error.to_string()),
                    }
                    self.refresh_schedules();
                }
            }
            Action::Char('d') => {
                if let Some(task) = self.schedules.get(self.schedule_selected) {
                    self.confirm = Some(
                        ConfirmModel::new(
                            "confirm-delete-schedule-title",
                            self.i18n.text_args(
                                "confirm-delete-schedule-message",
                                &[("title", task.title.as_str())],
                            ),
                            aox_ui::ActionRef::new(aox_ui::ActionId::new("schedule.delete")),
                        )
                        .destructive()
                        .with_context(format!("{}|{}", task.id, task.updated_at_ms)),
                    );
                }
            }
            Action::Quit => self.should_quit = true,
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Activity);
            }
            _ => {}
        }
    }

    fn refresh_jobs(&mut self) {
        self.jobs = self
            .ui
            .as_ref()
            .and_then(UiController::core)
            .map_or_else(Vec::new, |core| core.jobs().list());
        self.job_selected = self.job_selected.min(self.jobs.len().saturating_sub(1));
    }

    fn handle_jobs_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp | Action::JobsOpen => {
                self.close_surface(Surface::Activity);
            }
            Action::Up => {
                self.job_selected = self.job_selected.saturating_sub(1);
            }
            Action::Down => {
                if !self.jobs.is_empty() {
                    self.job_selected = (self.job_selected + 1).min(self.jobs.len() - 1);
                }
            }
            Action::Char('k') => {
                if let Some(job) = self.jobs.get(self.job_selected) {
                    self.confirm = Some(
                        ConfirmModel::new(
                            "confirm-kill-job-title",
                            self.i18n.text_args(
                                "confirm-kill-job-message",
                                &[("name", job.label_line().as_str())],
                            ),
                            aox_ui::ActionRef::new(aox_ui::ActionId::new("job.kill")),
                        )
                        .destructive()
                        .with_context(job.id.to_string()),
                    );
                }
            }
            Action::Quit => self.should_quit = true,
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Activity);
            }
            _ => {}
        }
    }

    fn handle_tasks_action(&mut self, action: Action) {
        if let Some(input) = &mut self.task_steer_edit {
            match action {
                Action::Char(character) => input.push(character),
                Action::Paste(text) => input.push_str(&sanitize_filter(&text)),
                Action::Backspace => {
                    input.pop();
                }
                Action::Submit => self.submit_task_steer(),
                Action::Escape | Action::CloseHelp => {
                    self.task_steer_edit = None;
                }
                Action::Cancel => {
                    self.task_steer_edit = None;
                    self.cancel_turn();
                }
                Action::Quit => self.should_quit = true,
                _ => {}
            }
            return;
        }
        if self.task_inspect {
            match action {
                Action::Escape | Action::CloseHelp | Action::Submit | Action::Backspace => {
                    self.task_inspect = false;
                    self.task_scroll = 0;
                }
                Action::TasksOpen => self.close_surface(Surface::Activity),
                Action::Up => {
                    self.task_scroll = self.task_scroll.saturating_sub(1);
                }
                Action::Down => {
                    self.task_scroll = self.task_scroll.saturating_add(1);
                }
                Action::Char('m') | Action::Char('M') => {
                    if self.tasks.get(self.task_selected).is_some() {
                        self.task_steer_edit = Some(String::new());
                        self.task_notice = None;
                    }
                }
                Action::Char('s') => self.stop_selected_task(),
                Action::Quit => self.should_quit = true,
                Action::Cancel => {
                    self.cancel_turn();
                    self.close_surface(Surface::Activity);
                }
                _ => {}
            }
            return;
        }
        match action {
            Action::Escape | Action::CloseHelp | Action::TasksOpen => {
                self.close_surface(Surface::Activity);
            }
            Action::Up => {
                self.task_selected = self.task_selected.saturating_sub(1);
                self.task_scroll = 0;
            }
            Action::Down => {
                if !self.tasks.is_empty() {
                    self.task_selected = (self.task_selected + 1).min(self.tasks.len() - 1);
                    self.task_scroll = 0;
                }
            }
            Action::Submit => {
                if self.tasks.get(self.task_selected).is_some() {
                    self.task_inspect = true;
                    self.task_scroll = 0;
                }
            }
            Action::Char('[') => {
                self.task_scroll = self.task_scroll.saturating_sub(1);
            }
            Action::Char(']') => {
                self.task_scroll = self.task_scroll.saturating_add(1);
            }
            Action::Char('m') | Action::Char('M') => {
                if self.tasks.get(self.task_selected).is_some() {
                    self.task_steer_edit = Some(String::new());
                    self.task_notice = None;
                }
            }
            Action::Char('s') => self.stop_selected_task(),
            Action::Quit => self.should_quit = true,
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Activity);
            }
            _ => {}
        }
    }

    fn stop_selected_task(&mut self) {
        if let (Some(core), Some(task)) = (
            self.ui.as_ref().and_then(UiController::core),
            self.tasks.get(self.task_selected),
        ) {
            if task.status == SubagentTaskStatus::Running {
                core.stop_task(task.id);
                self.tasks = core.tasks();
            }
        }
    }

    fn submit_task_steer(&mut self) {
        let Some(message) = self.task_steer_edit.take() else {
            return;
        };
        let message = message.trim();
        if message.is_empty() {
            return;
        }
        let Some(task) = self.tasks.get(self.task_selected).cloned() else {
            return;
        };
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        let instruction = format!(
            "Send a message to subagent {} ({}) via send_message: {}",
            task.name, task.id, message
        );
        let result = if self.status == AgentStatus::Running {
            core.steer(instruction)
        } else {
            core.submit(instruction)
        };
        match result {
            Ok(()) => {
                self.task_notice = Some(
                    self.i18n
                        .text_args("tasks-steered", &[("name", &task.name)]),
                );
            }
            Err(error) => {
                self.error = Some(error.notice());
            }
        }
    }

    pub fn open_extensions(&mut self, tab: ExtensionTab) {
        self.close_surface(Surface::Help);
        self.close_surface(Surface::Settings);
        self.close_surface(Surface::Diagnostics);
        self.close_surface(Surface::Activity);
        self.extension_tab = tab;
        self.open_surface(Surface::Extensions);
        match tab {
            ExtensionTab::Mcp => {
                self.mcp_notice = None;
                self.mcp_error = None;
                self.mcp_refresh_at = std::time::Instant::now();
                self.refresh_mcp();
            }
            ExtensionTab::Plugins => {
                self.plugin_input = None;
                self.plugin_error = None;
                self.plugin_notice = None;
                self.refresh_plugins();
            }
            ExtensionTab::Market => {
                self.discover_notice = None;
                self.discover_error = None;
                self.refresh_discover();
            }
        }
    }

    fn refresh_discover(&mut self) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.discover.clear();
            return;
        };
        match core.plugin_market_search("") {
            Ok(plugins) => {
                self.discover = plugins;
                self.discover_selected = if self.discover.is_empty() {
                    0
                } else {
                    self.discover_selected.min(self.discover.len() - 1)
                };
                self.discover_error = None;
            }
            Err(error) => {
                self.discover.clear();
                self.discover_error = Some(error.to_string());
            }
        }
    }

    fn handle_discover_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp => self.close_surface(Surface::Extensions),
            Action::Quit => self.should_quit = true,
            Action::Up => self.discover_selected = self.discover_selected.saturating_sub(1),
            Action::Down => {
                if !self.discover.is_empty() {
                    self.discover_selected =
                        (self.discover_selected + 1).min(self.discover.len() - 1);
                }
            }
            Action::Char('i') | Action::Char('I') => {
                let Some(plugin) = self.discover.get(self.discover_selected).cloned() else {
                    return;
                };
                let Some(version) = plugin.versions.first().cloned() else {
                    return;
                };
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.plugin_market_install(&plugin.id, &version))
                {
                    Some(Ok(installed)) => {
                        self.discover_notice = Some(format!("installed: {}", installed.join(", ")));
                        self.discover_error = None;
                    }
                    Some(Err(error)) => self.discover_error = Some(error.to_string()),
                    None => self.discover_error = Some("no core is attached".to_string()),
                }
                self.refresh_discover();
            }
            Action::Char('b') | Action::Char('B') => {
                let Some(plugin) = self.discover.get(self.discover_selected).cloned() else {
                    return;
                };
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.plugin_market_rollback(&plugin.id))
                {
                    Some(Ok(version)) => {
                        self.discover_notice = Some(format!("rolled back to {version}"));
                        self.discover_error = None;
                    }
                    Some(Err(error)) => self.discover_error = Some(error.to_string()),
                    None => self.discover_error = Some("no core is attached".to_string()),
                }
                self.refresh_discover();
            }
            Action::Char('g') | Action::Char('G') => {
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.plugin_market_collect_orphans())
                {
                    Some(Ok(removed)) if removed.is_empty() => {
                        self.discover_notice = Some("no orphan versions".to_string());
                        self.discover_error = None;
                    }
                    Some(Ok(removed)) => {
                        self.discover_notice = Some(format!("collected: {}", removed.join(", ")));
                        self.discover_error = None;
                    }
                    Some(Err(error)) => self.discover_error = Some(error.to_string()),
                    None => self.discover_error = Some("no core is attached".to_string()),
                }
                self.refresh_discover();
            }
            _ => {}
        }
    }

    fn refresh_mcp(&mut self) {
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.mcp_servers.clear();
            return;
        };
        self.mcp_servers = core.mcp_servers();
        self.mcp_selected = if self.mcp_servers.is_empty() {
            0
        } else {
            self.mcp_selected.min(self.mcp_servers.len() - 1)
        };
    }

    fn selected_mcp(&self) -> Option<McpServerView> {
        self.mcp_servers.get(self.mcp_selected).cloned()
    }

    fn handle_mcp_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp => self.close_surface(Surface::Extensions),
            Action::Quit => self.should_quit = true,
            Action::Up => {
                self.mcp_selected = self.mcp_selected.saturating_sub(1);
            }
            Action::Down => {
                if !self.mcp_servers.is_empty() {
                    self.mcp_selected = (self.mcp_selected + 1).min(self.mcp_servers.len() - 1);
                }
            }
            Action::Char('r') | Action::Char('R') => {
                let Some(server) = self.selected_mcp() else {
                    return;
                };
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.mcp_restart(&server.name))
                {
                    Some(Ok(())) => {
                        self.mcp_notice = Some(format!("{} restarted", server.name));
                        self.mcp_error = None;
                    }
                    Some(Err(error)) => self.mcp_error = Some(error.to_string()),
                    None => self.mcp_error = Some("no core is attached".to_string()),
                }
                self.refresh_mcp();
            }
            Action::Char('e') | Action::Char('E') => {
                let Some(server) = self.selected_mcp() else {
                    return;
                };
                let enabled = !server.enabled;
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.mcp_set_enabled(&server.name, enabled))
                {
                    Some(Ok(())) => {
                        self.mcp_notice = Some(format!(
                            "{}: {}",
                            server.name,
                            if enabled { "enabled" } else { "disabled" }
                        ));
                        self.mcp_error = None;
                    }
                    Some(Err(error)) => self.mcp_error = Some(error.to_string()),
                    None => self.mcp_error = Some("no core is attached".to_string()),
                }
                self.refresh_mcp();
            }
            Action::Char('x') | Action::Char('X') => {
                let Some(server) = self.selected_mcp() else {
                    return;
                };
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.mcp_remove_server(&server.name))
                {
                    Some(Ok(())) => {
                        self.mcp_notice = Some(format!("{} removed", server.name));
                        self.mcp_error = None;
                    }
                    Some(Err(error)) => self.mcp_error = Some(error.to_string()),
                    None => self.mcp_error = Some("no core is attached".to_string()),
                }
                self.refresh_mcp();
            }
            Action::Char('b') | Action::Char('B') => {
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.mcp_add_browser_preset(aox_types::BrowserPreset::Playwright))
                {
                    Some(Ok(())) => {
                        self.mcp_notice = Some("browser preset added: playwright".to_string());
                        self.mcp_error = None;
                    }
                    Some(Err(error)) => self.mcp_error = Some(error.to_string()),
                    None => self.mcp_error = Some("no core is attached".to_string()),
                }
                self.refresh_mcp();
            }
            Action::Char('p') | Action::Char('P') => {
                let Some(server) = self.selected_mcp() else {
                    return;
                };
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.mcp_probe(&server.name))
                {
                    Some(Ok(probe)) if probe.ok => {
                        self.mcp_notice = Some(format!(
                            "{}: {} tools in {} ms",
                            probe.server, probe.tool_count, probe.duration_ms
                        ));
                        self.mcp_error = None;
                    }
                    Some(Ok(probe)) => {
                        self.mcp_error = probe.error;
                    }
                    Some(Err(error)) => self.mcp_error = Some(error.to_string()),
                    None => self.mcp_error = Some("no core is attached".to_string()),
                }
            }
            Action::Char('o') | Action::Char('O') => {
                let Some(server) = self.selected_mcp() else {
                    return;
                };
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.mcp_begin_oauth(&server.name))
                {
                    Some(Ok(attempt)) => {
                        self.mcp_notice =
                            Some(format!("{}: {}", server.name, attempt.phase.as_str()));
                        self.mcp_error = None;
                    }
                    Some(Err(error)) => self.mcp_error = Some(error.to_string()),
                    None => self.mcp_error = Some("no core is attached".to_string()),
                }
                self.refresh_mcp();
            }
            Action::Char('c') | Action::Char('C') => {
                let Some(server) = self.selected_mcp() else {
                    return;
                };
                match self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map(|core| core.mcp_cancel_oauth(&server.name))
                {
                    Some(Ok(())) => {
                        self.mcp_notice = Some(format!("{}: authorization cancelled", server.name));
                        self.mcp_error = None;
                    }
                    Some(Err(error)) => self.mcp_error = Some(error.to_string()),
                    None => self.mcp_error = Some("no core is attached".to_string()),
                }
                self.refresh_mcp();
            }
            _ => {}
        }
    }

    fn refresh_plugins(&mut self) {
        self.refresh_mcp();
        match aox_api::plugin_views() {
            Ok(plugins) => {
                self.plugins = plugins;
                self.plugin_selected = if self.plugins.is_empty() {
                    0
                } else {
                    self.plugin_selected.min(self.plugins.len() - 1)
                };
            }
            Err(error) => {
                self.plugins.clear();
                self.plugin_selected = 0;
                self.plugin_error = Some(error.to_string());
            }
        }
        self.reset_plugin_grant_edit();
    }

    fn reset_plugin_grant_edit(&mut self) {
        self.plugin_grant_edit = self.plugins.get(self.plugin_selected).map(|plugin| {
            plugin
                .grant
                .clone()
                .unwrap_or_else(|| plugin.declared.clone())
        });
        self.plugin_grant_focus = self.plugin_grant_focus.min(9);
    }

    fn toggle_plugin_surface(&mut self) {
        let focus = self.plugin_grant_focus;
        let Some(surfaces) = &mut self.plugin_grant_edit else {
            return;
        };
        match focus {
            0 => surfaces.tools = !surfaces.tools,
            1 => surfaces.resources = !surfaces.resources,
            2 => surfaces.instructions = !surfaces.instructions,
            3 => surfaces.commands = !surfaces.commands,
            4 => surfaces.skills = !surfaces.skills,
            5 => surfaces.agents = !surfaces.agents,
            6 => surfaces.hooks = !surfaces.hooks,
            7 => surfaces.lsp = !surfaces.lsp,
            8 => surfaces.prompt_sections = !surfaces.prompt_sections,
            9 => {
                surfaces.sandbox = match surfaces.sandbox.as_str() {
                    "read-only" => "workspace-write",
                    "workspace-write" => "off",
                    _ => "read-only",
                }
                .to_string();
            }
            _ => {}
        }
    }

    fn apply_plugin_grant(&mut self) {
        let Some(surfaces) = self.plugin_grant_edit.clone() else {
            return;
        };
        let Some(id) = self
            .plugins
            .get(self.plugin_selected)
            .map(|plugin| plugin.id.clone())
        else {
            return;
        };
        self.plugin_error = None;
        match aox_api::enable_plugin_with_surfaces(&id, surfaces) {
            Ok(_) => {
                self.refresh_plugins();
                self.plugin_notice = Some(self.i18n.text("plugins-grant-saved"));
            }
            Err(error) => self.plugin_error = Some(error.to_string()),
        }
    }

    pub fn open_activity(&mut self, tab: ActivityTab) {
        self.close_surface(Surface::Help);
        self.close_surface(Surface::Settings);
        self.close_surface(Surface::Diagnostics);
        self.close_surface(Surface::Extensions);
        self.activity_tab = tab;
        self.open_surface(Surface::Activity);
        match tab {
            ActivityTab::Tasks => {
                self.task_selected = 0;
                self.task_scroll = 0;
                self.task_inspect = false;
                self.task_steer_edit = None;
                self.task_notice = None;
                self.tasks = self
                    .ui
                    .as_ref()
                    .and_then(UiController::core)
                    .map_or_else(Vec::new, CoreHandle::tasks);
            }
            ActivityTab::Jobs => {
                self.job_selected = 0;
                self.refresh_jobs();
            }
            ActivityTab::Schedules => {
                self.schedule_selected = 0;
                self.schedule_notice = None;
                self.schedule_error = None;
                self.refresh_schedules();
            }
            ActivityTab::Queue => {
                self.queue_edit = None;
                self.queue_edit_id = None;
                self.queue_notice = None;
                self.refresh_queue();
            }
            ActivityTab::Timeline => {
                if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                    self.timeline = core.lifecycle_timeline();
                }
                self.timeline_selected = self.timeline.len().saturating_sub(1);
            }
        }
    }

    fn handle_timeline_action(&mut self, action: Action) {
        match action {
            Action::Escape | Action::CloseHelp | Action::TimelineOpen => {
                self.close_surface(Surface::Activity);
            }
            Action::Up => {
                self.timeline_selected = self.timeline_selected.saturating_sub(1);
            }
            Action::Down => {
                if !self.timeline.is_empty() {
                    self.timeline_selected =
                        (self.timeline_selected + 1).min(self.timeline.len() - 1);
                }
            }
            Action::Quit => self.should_quit = true,
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Activity);
            }
            _ => {}
        }
    }

    fn refresh_queue(&mut self) {
        match self.ui.as_ref().and_then(UiController::core) {
            Some(core) => match core.queue() {
                Ok(queue) => {
                    self.queue = queue;
                    let count = self.queue.next_turn.len() + self.queue.next_step.len();
                    self.queue_selected = if count == 0 {
                        0
                    } else {
                        self.queue_selected.min(count - 1)
                    };
                }
                Err(error) => self.error = Some(error.notice()),
            },
            None => {
                self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            }
        }
    }

    fn queue_entries(&self) -> Vec<QueueEntry> {
        self.queue
            .next_turn
            .iter()
            .chain(self.queue.next_step.iter())
            .cloned()
            .collect()
    }

    fn handle_queue_action(&mut self, action: Action) {
        if let Some(input) = &mut self.queue_edit {
            match action {
                Action::Char(character) => input.push(character),
                Action::Paste(text) => input.push_str(&sanitize_filter(&text)),
                Action::Backspace => {
                    input.pop();
                }
                Action::Submit => {
                    if let (Some(core), Some(id), Some(text)) = (
                        self.ui.as_ref().and_then(UiController::core),
                        self.queue_edit_id,
                        self.queue_edit.clone(),
                    ) {
                        if let Err(error) = core.edit_queued(id, text) {
                            self.error = Some(error.notice());
                        }
                    }
                    self.queue_edit = None;
                    self.queue_edit_id = None;
                    self.refresh_queue();
                }
                Action::Escape | Action::CloseHelp => {
                    self.queue_edit = None;
                    self.queue_edit_id = None;
                }
                Action::Cancel => {
                    self.queue_edit = None;
                    self.queue_edit_id = None;
                    self.cancel_turn();
                }
                Action::Quit => self.should_quit = true,
                _ => {}
            }
            return;
        }
        let entries = self.queue_entries();
        match action {
            Action::Up => self.queue_selected = self.queue_selected.saturating_sub(1),
            Action::Down => {
                if !entries.is_empty() {
                    self.queue_selected = (self.queue_selected + 1).min(entries.len() - 1);
                }
            }
            Action::Char('e') | Action::Char('E') => {
                if let Some(entry) = entries.get(self.queue_selected) {
                    self.queue_edit = Some(entry.text.clone());
                    self.queue_edit_id = Some(entry.id);
                }
            }
            Action::Char('d') | Action::Char('D') => {
                if let Some(entry) = entries.get(self.queue_selected) {
                    let id = entry.id;
                    if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                        if let Err(error) = core.remove_queued(id) {
                            self.error = Some(error.notice());
                        } else {
                            self.queue_notice = Some(self.i18n.text("queue-removed"));
                        }
                    }
                    self.refresh_queue();
                }
            }
            Action::Char('s') | Action::Char('S') => {
                if let Some(entry) = entries.get(self.queue_selected) {
                    if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
                        let text = entry.text.clone();
                        let id = entry.id;
                        if let Err(error) = core.remove_queued(id) {
                            self.error = Some(error.notice());
                        } else if let Err(error) = core.steer(text) {
                            self.error = Some(error.notice());
                        } else {
                            self.queue_notice = Some(self.i18n.text("queue-steered"));
                        }
                    }
                    self.refresh_queue();
                }
            }
            Action::Escape | Action::CloseHelp => self.close_surface(Surface::Activity),
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Activity);
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn handle_plugins_action(&mut self, action: Action) {
        if self.plugin_input.is_some() {
            match action {
                Action::Char(character) => {
                    if let Some(input) = &mut self.plugin_input {
                        input.push(character);
                    }
                }
                Action::Paste(text) => {
                    if let Some(input) = &mut self.plugin_input {
                        input.push_str(&sanitize_filter(&text));
                    }
                }
                Action::Backspace => {
                    if let Some(input) = &mut self.plugin_input {
                        input.pop();
                    }
                }
                Action::Submit => self.install_plugin_from_input(),
                Action::Escape | Action::CloseHelp => self.plugin_input = None,
                Action::Cancel => {
                    self.plugin_input = None;
                    self.cancel_turn();
                }
                Action::Quit => self.should_quit = true,
                _ => {}
            }
            return;
        }
        match action {
            Action::Escape | Action::CloseHelp => self.close_surface(Surface::Extensions),
            Action::Up => {
                self.plugin_selected = self.plugin_selected.saturating_sub(1);
                self.reset_plugin_grant_edit();
            }
            Action::Down => {
                if !self.plugins.is_empty() {
                    self.plugin_selected = (self.plugin_selected + 1).min(self.plugins.len() - 1);
                }
                self.reset_plugin_grant_edit();
            }
            Action::Char('[') => {
                self.plugin_grant_focus = self.plugin_grant_focus.saturating_sub(1);
            }
            Action::Char(']') => {
                self.plugin_grant_focus = (self.plugin_grant_focus + 1).min(9);
            }
            Action::Char(' ') => self.toggle_plugin_surface(),
            Action::Char('g') | Action::Char('G') => self.apply_plugin_grant(),
            Action::Char('e') | Action::Char('E') => {
                self.run_plugin_action(|id| aox_api::enable_plugin(id).map(|_| ()));
            }
            Action::Char('d') | Action::Char('D') => {
                self.run_plugin_action(aox_api::disable_plugin);
            }
            Action::Char('u') | Action::Char('U') => {
                self.run_plugin_action(aox_api::uninstall_plugin);
            }
            Action::Char('i') | Action::Char('I') => {
                self.plugin_error = None;
                self.plugin_notice = None;
                self.plugin_input = Some(String::new());
            }
            Action::Char('a') | Action::Char('A') => self.approve_pending_mcp(),
            Action::Char('r') | Action::Char('R') => {
                self.plugin_error = None;
                self.refresh_plugins();
            }
            Action::Cancel => {
                self.cancel_turn();
                self.close_surface(Surface::Extensions);
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    fn run_plugin_action(&mut self, action: impl FnOnce(&str) -> Result<(), aox_api::CoreError>) {
        let Some(id) = self
            .plugins
            .get(self.plugin_selected)
            .map(|plugin| plugin.id.clone())
        else {
            return;
        };
        self.plugin_error = None;
        match action(&id) {
            Ok(()) => self.refresh_plugins(),
            Err(error) => self.plugin_error = Some(error.to_string()),
        }
    }

    fn approve_pending_mcp(&mut self) {
        let Some(pending) = self.diagnostics.pending_mcp.first().cloned() else {
            self.plugin_notice = Some(self.i18n.text("plugins-no-pending"));
            return;
        };
        let workspace = if self.diagnostics.workspace.is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            std::path::PathBuf::from(&self.diagnostics.workspace)
        };
        self.plugin_error = None;
        match aox_api::approve_mcp_server(&workspace, &pending) {
            Ok(()) => {
                self.diagnostics
                    .pending_mcp
                    .retain(|server| server.name != pending.name);
                self.plugin_notice = Some(
                    self.i18n
                        .text_args("plugins-approved", &[("name", &pending.name)]),
                );
            }
            Err(error) => self.plugin_error = Some(error.to_string()),
        }
    }

    fn install_plugin_from_input(&mut self) {
        let Some(raw) = self.plugin_input.clone() else {
            return;
        };
        let path = raw.trim();
        if path.is_empty() {
            self.plugin_error = Some("plugin manifest path is required".to_string());
            return;
        }
        self.plugin_error = None;
        match aox_api::install_plugin(std::path::Path::new(path)) {
            Ok(plugin) => {
                self.plugin_input = None;
                self.refresh_plugins();
                if let Some(index) = self.plugins.iter().position(|view| view.id == plugin.id) {
                    self.plugin_selected = index;
                    self.reset_plugin_grant_edit();
                }
            }
            Err(error) => {
                self.plugin_error = Some(error.to_string());
                self.plugin_input = Some(raw);
            }
        }
    }

    fn cancel_turn(&mut self) {
        self.later_queue.clear();
        self.later_count = 0;
        if let Some(core) = self.ui.as_ref().and_then(UiController::core) {
            let _ = core.cancel(AbortReason::UserCancel, false);
        }
    }

    fn handle_picker_action(&mut self, action: Action) {
        let confirming = self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.confirming_prune);
        if confirming {
            match action {
                Action::Char('y') | Action::Char('Y') | Action::Submit => self.confirm_prune(),
                Action::Char('n') | Action::Char('N') | Action::Escape => self.cancel_prune(),
                Action::Cancel => {
                    self.cancel_prune();
                    self.cancel_turn();
                }
                Action::Quit => self.should_quit = true,
                _ => {}
            }
            return;
        }
        match action {
            Action::Up => self.picker_move(-1),
            Action::Down => self.picker_move(1),
            Action::Submit => self.picker_choose(),
            Action::Escape => {
                self.picker = None;
                if !self.ui.as_ref().is_some_and(UiController::is_attached) {
                    self.switch_to = Some(None);
                }
            }
            Action::Cancel => {
                self.cancel_turn();
                self.picker = None;
            }
            Action::Char(character) => {
                self.picker_filter.push(character);
                self.reset_picker_selection();
            }
            Action::Backspace => {
                self.picker_filter.pop();
                self.reset_picker_selection();
            }
            Action::Paste(text) => {
                self.picker_filter.push_str(&sanitize_filter(&text));
                self.reset_picker_selection();
            }
            Action::SessionFork => self.picker_fork(),
            Action::SessionPrune => self.start_prune_preview(),
            Action::SessionNew => {
                if !self.read_only_refusal() {
                    self.switch_to = Some(None);
                }
            }
            Action::Quit => self.should_quit = true,
            _ => {}
        }
    }

    #[must_use]
    pub fn core_session_id(&self) -> Option<SessionId> {
        self.ui.as_ref().and_then(UiController::session_id)
    }

    pub fn open_sessions(&mut self) {
        if !self.reload_sessions() {
            return;
        }
        self.picker = Some(SessionPicker::default());
        self.picker_filter.clear();
        self.close_surface(Surface::Activity);
        self.close_surface(Surface::Activity);
    }

    fn reload_sessions(&mut self) -> bool {
        let Some(root) = &self.session_root else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::SessionRoot));
            return false;
        };
        match aox_api::list_sessions(root) {
            Ok(sessions) => {
                self.sessions = sessions;
                let count = self.filtered_sessions().len();
                if let Some(picker) = &mut self.picker {
                    picker.selected = picker.selected.min(count.saturating_sub(1));
                }
                true
            }
            Err(error) => {
                self.error = Some(error.notice());
                false
            }
        }
    }

    pub fn filtered_sessions(&self) -> Vec<&SessionSummary> {
        let filter = self.picker_filter.trim().to_lowercase();
        self.sessions
            .iter()
            .filter(|session| session.origin != aox_api::SessionOrigin::Subagent)
            .filter(|session| session.delegation_depth == 0)
            .filter(|session| {
                filter.is_empty()
                    || session
                        .title
                        .as_deref()
                        .is_some_and(|title| title.to_lowercase().contains(&filter))
                    || session.cwd.to_lowercase().contains(&filter)
                    || session.id.to_string().contains(&filter)
            })
            .collect()
    }

    fn selected_session(&self) -> Option<SessionId> {
        let picker = self.picker.as_ref()?;
        self.filtered_sessions()
            .get(picker.selected)
            .map(|session| session.id)
    }

    fn picker_move(&mut self, delta: i32) {
        let count = self.filtered_sessions().len();
        if count == 0 {
            return;
        }
        let Some(picker) = &mut self.picker else {
            return;
        };
        let current = picker.selected as i32 + delta;
        picker.selected = current.clamp(0, count as i32 - 1) as usize;
    }

    fn reset_picker_selection(&mut self) {
        if let Some(picker) = &mut self.picker {
            picker.selected = 0;
        }
    }

    fn picker_choose(&mut self) {
        if let Some(id) = self.selected_session() {
            if Some(id) == self.core_session_id() {
                self.picker = None;
                return;
            }
            if let Some(root) = &self.session_root {
                if let Err(error) = aox_api::check_session(root, id) {
                    self.error = Some(error.notice());
                    return;
                }
            }
            self.switch_to = Some(Some(id));
        }
    }

    fn picker_fork(&mut self) {
        if self.read_only_refusal() {
            return;
        }
        let Some(id) = self.selected_session() else {
            return;
        };
        let Some(root) = &self.session_root else {
            return;
        };
        match aox_api::fork_session(root, id) {
            Ok(forked) => self.switch_to = Some(Some(forked)),
            Err(error) => {
                self.error = Some(error.notice());
            }
        }
    }

    fn start_prune_preview(&mut self) {
        if self.read_only_refusal() {
            return;
        }
        let Some(root) = &self.session_root else {
            return;
        };
        let keep = self.ui.as_ref().and_then(UiController::session_id);
        match aox_api::prune_sessions(root, keep, self.retention_days, true) {
            Ok(preview) => {
                if let Some(picker) = &mut self.picker {
                    picker.prune = Some(preview);
                    picker.confirming_prune = true;
                }
            }
            Err(error) => {
                self.error = Some(error.notice());
            }
        }
    }

    fn read_only_refusal(&mut self) -> bool {
        if !self.diagnostics.read_only {
            return false;
        }
        self.error = Some(Notice::new(
            aox_api::ErrorCode::InvalidInput,
            "session is read-only".to_string(),
        ));
        true
    }

    fn confirm_prune(&mut self) {
        if self.read_only_refusal() {
            return;
        }
        let Some(root) = &self.session_root else {
            return;
        };
        let ids = self
            .picker
            .as_ref()
            .and_then(|picker| picker.prune.as_ref())
            .map(|preview| {
                preview
                    .sessions
                    .iter()
                    .map(|session| session.id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let keep = self.ui.as_ref().and_then(UiController::session_id);
        match aox_api::prune_selected(root, &ids, keep, self.retention_days) {
            Ok(()) => {
                if let Some(picker) = &mut self.picker {
                    picker.confirming_prune = false;
                    picker.prune = None;
                }
                let _ = self.reload_sessions();
            }
            Err(error) => {
                self.error = Some(error.notice());
                self.cancel_prune();
                let _ = self.reload_sessions();
            }
        }
    }

    fn cancel_prune(&mut self) {
        if let Some(picker) = &mut self.picker {
            picker.confirming_prune = false;
            picker.prune = None;
        }
    }

    fn handle_question_action(&mut self, action: Action) {
        match action {
            Action::Quit => self.should_quit = true,
            Action::Escape | Action::QuestionCancel => {
                self.finish_question(QuestionOutcome::Cancelled);
            }
            Action::Cancel => self.cancel_turn(),
            Action::QuestionSelect(index) => {
                let Some(question) = self.current_question() else {
                    return;
                };
                let Some(option) = question.options.get(index) else {
                    return;
                };
                let multi = question.multi_select;
                let label = option.label.clone();
                let Some(selected) = self.question_selected.get_mut(self.question_index) else {
                    return;
                };
                if multi {
                    if !selected.remove(&label) {
                        selected.insert(label);
                    }
                } else if selected.contains(&label) {
                    selected.clear();
                } else {
                    selected.clear();
                    selected.insert(label);
                }
            }
            Action::QuestionNext => self.advance_question(),
            Action::QuestionScroll(delta) => {
                let max = i32::from(self.question_scroll_max);
                self.question_scroll =
                    (i32::from(self.question_scroll) + delta).clamp(0, max) as u16;
            }
            Action::QuestionSkip => {
                if let Some(selected) = self.question_selected.get_mut(self.question_index) {
                    selected.clear();
                }
                self.advance_question();
            }
            Action::QuestionInput(character) => {
                if let Some(custom) = self.question_custom.get_mut(self.question_index) {
                    if custom.chars().count() < 4_000 {
                        custom.push(character);
                    }
                }
            }
            Action::QuestionBackspace => {
                if let Some(custom) = self.question_custom.get_mut(self.question_index) {
                    custom.pop();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn question_free_text(&self) -> bool {
        self.current_question()
            .is_some_and(|question| question.options.is_empty())
    }

    fn current_question(&self) -> Option<&aox_api::UserQuestion> {
        self.pending_question
            .as_ref()
            .and_then(|view| view.questions.get(self.question_index))
    }

    fn advance_question(&mut self) {
        let Some(view) = self.pending_question.clone() else {
            return;
        };
        let Some(question) = view.questions.get(self.question_index) else {
            return;
        };
        let selected = self
            .question_selected
            .get(self.question_index)
            .map(|selected| selected.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let custom = self
            .question_custom
            .get(self.question_index)
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        self.question_answers[self.question_index] = Some(UserAnswer {
            id: question.id.clone(),
            selected,
            custom,
        });
        if self.question_index + 1 < view.questions.len() {
            self.question_index += 1;
        } else {
            let answers = view
                .questions
                .iter()
                .enumerate()
                .map(|(index, question)| {
                    self.question_answers
                        .get(index)
                        .cloned()
                        .flatten()
                        .unwrap_or(UserAnswer {
                            id: question.id.clone(),
                            selected: Vec::new(),
                            custom: None,
                        })
                })
                .collect();
            self.finish_question(QuestionOutcome::Answered(UserAnswerBatch { answers }));
        }
    }

    fn finish_question(&mut self, outcome: QuestionOutcome) {
        let Some(question) = self.pending_question.clone() else {
            return;
        };
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        match core.respond_question(question.call_id, outcome) {
            Ok(()) => {
                self.pending_question = None;
                self.question_index = 0;
                self.question_selected.clear();
                self.question_answers.clear();
            }
            Err(error) => self.error = Some(error.notice()),
        }
    }

    fn respond_approval(&mut self, outcome: ApprovalOutcome) {
        let Some(approval) = self.pending_approval.clone() else {
            return;
        };
        if outcome.is_allowed() && now_ms() < self.approval_armed_at {
            self.push_notice_text(
                NoticeLevel::Warning,
                self.i18n.text("notice-approval-arming"),
            );
            return;
        }
        let Some(core) = self.ui.as_ref().and_then(UiController::core) else {
            self.error = Some(Notice::plain(aox_api::ErrorCode::CoreUnavailable));
            return;
        };
        match core.respond_permission(approval.id, outcome) {
            Ok(()) => {
                self.pending_approval = None;
                self.last_approval_id = None;
                self.approval_choice = 0;
            }
            Err(error) => {
                self.error = Some(error.notice());
            }
        }
    }

    fn clear_stream(&mut self) {
        self.stream_text.clear();
        self.stream_reasoning.clear();
        self.tool_activity = None;
    }

    #[must_use]
    pub fn usage_text(&self) -> Option<String> {
        (self.usage.total_tokens() > 0).then(|| {
            self.i18n.text_args(
                "usage-summary",
                &[
                    ("label", &self.i18n.text("token-label")),
                    ("input", &self.usage.context_tokens().to_string()),
                    ("output", &self.usage.output_tokens.to_string()),
                ],
            )
        })
    }

    #[must_use]
    pub fn notice_text(&self, notice: &Notice) -> String {
        let id = notice.message_key().as_str();
        let text = self.i18n.text(id);
        if text == id {
            notice.message_key().english().to_string()
        } else {
            text
        }
    }

    #[must_use]
    pub fn turn_status_text(&self, reason: &TurnEndReason) -> String {
        let key = match reason {
            TurnEndReason::Completed => "turn-status-completed",
            TurnEndReason::Forked => "turn-status-forked",
            TurnEndReason::Interrupted => "turn-status-interrupted",
            TurnEndReason::Aborted { .. } => "turn-status-aborted",
            TurnEndReason::Blocked { .. } => "turn-status-blocked",
            TurnEndReason::Error { .. } => "turn-status-error",
            TurnEndReason::MaxTokens => "turn-status-max-tokens",
            TurnEndReason::MaxSteps => "turn-status-max-steps",
            TurnEndReason::MaxTurns => "turn-status-max-turns",
        };
        self.i18n.text(key)
    }

    #[must_use]
    pub fn status_text(&self) -> String {
        match self.status {
            AgentStatus::Idle => self.i18n.text("status-idle"),
            AgentStatus::Running => self.i18n.text("status-running"),
            AgentStatus::Maintenance => self.i18n.text("status-maintenance"),
            AgentStatus::Disposed => self.i18n.text("status-disposed"),
        }
    }

    #[must_use]
    pub fn turn_end_text(&self) -> Option<String> {
        if self.status != AgentStatus::Idle {
            return None;
        }
        let reason = self.last_turn_end.as_ref()?;
        let text = match reason {
            TurnEndReason::Completed | TurnEndReason::Forked => return None,
            TurnEndReason::Interrupted => self.i18n.text("turn-interrupted"),
            TurnEndReason::Aborted { .. } => self.i18n.text("turn-aborted"),
            TurnEndReason::Blocked { reason } => {
                format!("{}: {reason}", self.i18n.text("turn-blocked"))
            }
            TurnEndReason::Error { code, message } => {
                let label = aox_api::ErrorCode::parse(code).map_or_else(
                    || self.i18n.text("turn-error"),
                    |code| self.i18n.text(code.message_key().as_str()),
                );
                format!("{label} ({code}): {message}")
            }
            TurnEndReason::MaxTokens => self.i18n.text("turn-max-tokens"),
            TurnEndReason::MaxSteps => self.i18n.text("turn-max-steps"),
            TurnEndReason::MaxTurns => self.i18n.text("turn-max-turns"),
        };
        Some(text)
    }
}

fn resolve_model_tokens(
    catalog: &aox_api::ProviderCatalogView,
    active_provider: Option<&str>,
    tokens: &[&str],
) -> Option<ModelSelection> {
    let first = *tokens.first()?;
    let match_model = |provider: &aox_api::ProviderView, query: &str, effort_arg: Option<&str>| {
        let model = provider.models.iter().find(|model| {
            model.key.eq_ignore_ascii_case(query)
                || model.model.eq_ignore_ascii_case(query)
                || model.display_name.eq_ignore_ascii_case(query)
        })?;
        let reasoning_effort = effort_arg
            .and_then(|wanted| {
                model
                    .reasoning_efforts
                    .iter()
                    .find(|effort| effort.eq_ignore_ascii_case(wanted))
                    .cloned()
                    .or_else(|| Some(wanted.to_string()))
            })
            .or_else(|| model.default_reasoning.clone());
        Some(ModelSelection {
            provider: provider.id.clone(),
            model: model.key.clone(),
            reasoning_effort,
        })
    };
    if let Some((provider_query, model_query)) = first.split_once('/') {
        let provider = catalog
            .providers
            .iter()
            .find(|provider| provider.id.eq_ignore_ascii_case(provider_query))?;
        return match_model(provider, model_query, tokens.get(1).copied());
    }
    if tokens.len() >= 2 {
        if let Some(provider) = catalog
            .providers
            .iter()
            .find(|provider| provider.id.eq_ignore_ascii_case(first))
        {
            if let Some(selection) = match_model(provider, tokens[1], tokens.get(2).copied()) {
                return Some(selection);
            }
        }
    }
    if let Some(active) = active_provider {
        if let Some(provider) = catalog.providers.iter().find(|p| p.id == active) {
            if let Some(selection) = match_model(provider, first, tokens.get(1).copied()) {
                return Some(selection);
            }
        }
    }
    catalog
        .providers
        .iter()
        .find_map(|provider| match_model(provider, first, tokens.get(1).copied()))
}

fn parse_directory_args(args: &str) -> (bool, &str) {
    let input = args.trim();
    if input == "--trust" {
        return (true, "");
    }
    if let Some(rest) = input.strip_prefix("--trust ") {
        return (true, rest.trim());
    }
    (false, input)
}

fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn sanitize_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut output = String::with_capacity(normalized.len());
    for character in normalized.chars() {
        match character {
            '\n' => output.push('\n'),
            '\t' => output.push_str("    "),
            control if control.is_control() => {}
            other => output.push(other),
        }
    }
    output
}

fn initial_focus() -> FocusManager {
    let shell = FocusScope::new("shell", FocusScopeKind::Shell).with_targets(vec![
        FocusTarget::new("shell.composer", FocusRole::Editor).with_order(0),
        FocusTarget::new("shell.context.model", FocusRole::Chip).with_order(1),
        FocusTarget::new("shell.context.send", FocusRole::Button).with_order(2),
    ]);
    let mut focus = FocusManager::new(shell);
    let _ = focus.focus(&FocusId::new("shell.composer"));
    focus
}

#[must_use]
pub(crate) fn setting_value_label(value: &aox_api::SettingValue) -> String {
    match value {
        aox_api::SettingValue::Bool(true) => "on".to_string(),
        aox_api::SettingValue::Bool(false) => "off".to_string(),
        aox_api::SettingValue::Integer(value) => value.to_string(),
        aox_api::SettingValue::Text(value) => {
            let line = value.lines().next().unwrap_or_default();
            let mut text = line.chars().take(48).collect::<String>();
            if line.chars().count() > 48 {
                text.push('…');
            }
            text
        }
        aox_api::SettingValue::Enum(value) => value.clone(),
        aox_api::SettingValue::Null => "-".to_string(),
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn sanitize_filter(text: &str) -> String {
    sanitize_text(text).replace('\n', " ")
}

fn pending_tool(messages: &[Message]) -> Option<String> {
    let message = messages.last()?;
    if message.role != MessageRole::Assistant {
        return None;
    }
    message.content.iter().find_map(|block| match block {
        ContentBlock::ToolCall { name, .. } => Some(name.clone()),
        _ => None,
    })
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(ui) = &mut self.ui {
            ui.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_i18n::{I18n, Locale};

    fn app() -> App {
        App::new(I18n::new(Locale::EnUs).unwrap())
    }

    #[test]
    fn directory_args_split_the_trust_flag() {
        assert_eq!(parse_directory_args("--trust /tmp/x"), (true, "/tmp/x"));
        assert_eq!(parse_directory_args("--trust"), (true, ""));
        assert_eq!(parse_directory_args("  /tmp/x  "), (false, "/tmp/x"));
        assert_eq!(parse_directory_args(""), (false, ""));
    }

    #[test]
    fn directory_picker_browses_and_uses_the_current_directory() {
        let temp = tempfile::tempdir().unwrap();
        let child = temp.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let mut app = app();
        app.working_directory = temp.path().to_string_lossy().to_string();
        app.open_directory_picker(DirectoryPurpose::AdditionalRoot, false);
        let picker = app.directory_picker.as_ref().unwrap();
        assert_eq!(picker.entries.len(), 1);
        assert_eq!(picker.selected, 0);
        app.handle_action(Action::Down);
        app.handle_action(Action::Submit);
        assert_eq!(
            app.directory_picker.as_ref().unwrap().current,
            child.canonicalize().unwrap()
        );
        app.handle_action(Action::Backspace);
        assert_eq!(
            app.directory_picker.as_ref().unwrap().current,
            temp.path().canonicalize().unwrap()
        );
        app.handle_action(Action::Escape);
        assert!(app.directory_picker.is_none());
    }

    #[test]
    fn plugin_grant_editor_toggles_surfaces() {
        let mut app = app();
        app.plugin_grant_edit = Some(aox_api::PluginSurfaceView {
            sandbox: "read-only".to_string(),
            ..aox_api::PluginSurfaceView::default()
        });
        app.plugin_grant_focus = 0;
        app.toggle_plugin_surface();
        assert!(app.plugin_grant_edit.as_ref().unwrap().tools);
        app.plugin_grant_focus = 9;
        app.toggle_plugin_surface();
        assert_eq!(
            app.plugin_grant_edit.as_ref().unwrap().sandbox,
            "workspace-write"
        );
        app.toggle_plugin_surface();
        assert_eq!(app.plugin_grant_edit.as_ref().unwrap().sandbox, "off");
    }

    #[test]
    fn a_new_approval_ignores_confirm_keys_until_armed() {
        let mut app = app();
        app.set_approval_arm_ms(10_000);
        app.pending_approval = Some(ApprovalView {
            id: aox_api::ApprovalId::new(),
            call_id: aox_api::ToolCallId::new("call-1").unwrap(),
            tool_name: "write_file".to_string(),
            reason: "test".to_string(),
            input: serde_json::json!({}),
            rule_preview: String::new(),
        });
        app.approval_armed_at = now_ms().saturating_add(10_000);
        app.respond_approval(ApprovalOutcome::AllowedOnce);
        assert!(app.pending_approval.is_some());
        assert!(app
            .notices
            .items()
            .iter()
            .any(|notice| notice.message.contains("unlock")));
    }

    #[test]
    fn bypass_mode_needs_a_second_confirmation() {
        let mut app = app();
        app.settings_view = Some(aox_api::SettingsView {
            settings: vec![aox_api::SettingView {
                key: "permissions.mode".to_string(),
                group: "permissions".to_string(),
                label_key: "settings-permission".to_string(),
                description_key: "settings-permission-desc".to_string(),
                kind: aox_config::options::SettingKind::Enum,
                hot: aox_config::options::SettingHot::Live,
                value: aox_api::SettingValue::Enum("auto".to_string()),
                choices: vec!["auto".to_string(), "bypass_permissions".to_string()],
                min: None,
                max: None,
                advanced: false,
            }],
        });
        app.settings_selected = 2;
        app.settings_edit = Some("bypass_permissions".to_string());
        app.apply_settings_edit();
        assert_eq!(app.pending_bypass.as_deref(), Some("bypass_permissions"));
        assert!(app
            .settings_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Enter again")));
        assert!(app.settings_edit.is_some());
    }

    #[test]
    fn add_dir_without_a_core_reports_unavailable() {
        let mut app = app();
        app.input = "/add-dir some-dir".to_string();
        app.submit();
        assert_eq!(
            app.error.as_ref().map(Notice::code),
            Some(aox_api::ErrorCode::CoreUnavailable)
        );
    }

    #[test]
    fn cd_and_add_dir_reach_the_session_service() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let nested = project.join("nested");
        let sibling = project.join("sibling");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&nested).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let settings = aox_api::CoreSettings {
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
            workspace: project.clone(),
            ..aox_api::CoreSettings::default()
        };
        let core = CoreHandle::open_local(
            root.path().join("sessions"),
            None,
            project.to_string_lossy(),
            &settings,
        )
        .unwrap();
        let mut app = app().with_core(core);

        app.input = "/cd nested".to_string();
        app.submit();
        assert_eq!(
            app.working_directory,
            nested.canonicalize().unwrap().to_string_lossy()
        );

        app.input = format!("/add-dir {}", sibling.display());
        app.submit();
        assert!(app.error.is_none(), "{:?}", app.error);
        assert_eq!(
            app.ui
                .as_ref()
                .and_then(UiController::core)
                .unwrap()
                .additional_directories(),
            vec![sibling
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .to_string()]
        );
    }
}
