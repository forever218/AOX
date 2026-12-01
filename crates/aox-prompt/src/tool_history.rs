//! Per-route tool declaration history.
//!
//! Request headers record the exact tool declarations sent on a route, and a
//! tool-set change is a developer message citing the header that defines the
//! new set. Folding both reconstructs the declarations a route actually saw
//! without relying on the current registry.

use std::collections::{BTreeMap, BTreeSet};

use aox_session::{RequestHeaderReason, SessionEvent, SessionEventData, ToolSetChange};
use aox_types::{ContentBlock, EventSeq, Message, MessageRole, MessageSource, ToolSchema};

/// The provider/model pair a request declaration belongs to.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ToolRoute {
    pub provider: String,
    pub model: String,
}

/// One recorded tool-set change and the exact set its header declares.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolHistoryUpdate {
    pub message_seq: EventSeq,
    pub header_seq: EventSeq,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// The exact set reconstructed from the baseline and this change.
    pub tools: Vec<ToolSchema>,
    /// Whether the cited header's names equal the previous set with the
    /// recorded additions and removals applied.
    pub consistent: bool,
}

/// One route's declaration series.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolRouteHistory {
    pub route: ToolRoute,
    /// Declarations that opened the current series.
    pub baseline: Vec<ToolSchema>,
    /// Tool-set changes recorded after the baseline, in order.
    pub updates: Vec<ToolHistoryUpdate>,
    /// The exact declaration set of the route's latest header.
    pub active: Vec<ToolSchema>,
    pub header_seq: EventSeq,
}

impl ToolRouteHistory {
    /// The exact set reconstructed from the last recorded change. Falls back to
    /// the latest header when no later change explains it, or when the log
    /// predates tool-set change messages.
    #[must_use]
    pub fn reconstructed(&self) -> Vec<ToolSchema> {
        match self.updates.last() {
            Some(update) if update.consistent && update.header_seq == self.header_seq => {
                update.tools.clone()
            }
            _ => self.active.clone(),
        }
    }
}

#[derive(Clone, Debug)]
struct HeaderRecord {
    route: ToolRoute,
    tools: Vec<ToolSchema>,
}

#[derive(Clone, Debug)]
struct RouteState {
    baseline: Vec<ToolSchema>,
    /// Header that opened the current series.
    series_start: EventSeq,
    declared: BTreeMap<String, ToolSchema>,
    /// Names retained in the declaration series, in baseline/add order.
    available: Vec<String>,
    updates: Vec<ToolHistoryUpdate>,
    active: Vec<ToolSchema>,
    header_seq: EventSeq,
}

impl RouteState {
    fn new(seq: EventSeq, tools: &[ToolSchema]) -> Self {
        Self {
            baseline: tools.to_vec(),
            series_start: seq,
            declared: tools
                .iter()
                .map(|tool| (tool.name.clone(), tool.clone()))
                .collect(),
            available: tools.iter().map(|tool| tool.name.clone()).collect(),
            updates: Vec::new(),
            active: tools.to_vec(),
            header_seq: seq,
        }
    }

    fn redeclared(&self, tools: &[ToolSchema]) -> bool {
        tools.iter().any(|tool| {
            self.declared
                .get(&tool.name)
                .is_some_and(|before| before != tool)
        })
    }

    fn advance(&mut self, seq: EventSeq, tools: &[ToolSchema]) {
        self.active = tools.to_vec();
        self.header_seq = seq;
        for tool in tools {
            self.declared.insert(tool.name.clone(), tool.clone());
        }
    }

    fn apply_change(
        &mut self,
        cited: &[ToolSchema],
        change: &ToolSetChange,
    ) -> (Vec<ToolSchema>, bool) {
        for name in &change.added {
            if let Some(tool) = cited.iter().find(|tool| tool.name == *name) {
                self.declared.insert(name.clone(), tool.clone());
            }
            if !self.available.contains(name) {
                self.available.push(name.clone());
            }
        }
        self.available
            .retain(|name| !change.removed.iter().any(|removed| removed == name));
        let tools = self
            .available
            .iter()
            .filter_map(|name| self.declared.get(name).cloned())
            .collect::<Vec<_>>();
        let folded = self.available.iter().cloned().collect::<BTreeSet<_>>();
        let cited_names = cited
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<BTreeSet<_>>();
        let consistent = folded == cited_names
            && change.added.iter().all(|name| cited_names.contains(name))
            && change
                .removed
                .iter()
                .all(|name| !cited_names.contains(name));
        (tools, consistent)
    }
}

/// Folds request headers and tool-set change messages into per-route history.
#[derive(Clone, Debug, Default)]
pub struct ToolHistoryProjection {
    headers: BTreeMap<EventSeq, HeaderRecord>,
    routes: BTreeMap<ToolRoute, RouteState>,
}

impl ToolHistoryProjection {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn from_events(events: &[SessionEvent]) -> Self {
        let mut projection = Self::new();
        for event in events {
            projection.apply(event);
        }
        projection
    }

    pub fn apply(&mut self, event: &SessionEvent) {
        match &event.data {
            SessionEventData::RequestHeader { header, reason } => {
                let route = ToolRoute {
                    provider: header.provider.clone(),
                    model: header.model.clone(),
                };
                let tools = &header.tool_schemas;
                self.headers.insert(
                    event.seq,
                    HeaderRecord {
                        route: route.clone(),
                        tools: tools.clone(),
                    },
                );
                let restart = match self.routes.get(&route) {
                    None => true,
                    Some(state) => {
                        matches!(
                            reason,
                            RequestHeaderReason::Initial | RequestHeaderReason::Compaction
                        ) || state.redeclared(tools)
                    }
                };
                if restart {
                    self.routes.insert(route, RouteState::new(event.seq, tools));
                } else if let Some(state) = self.routes.get_mut(&route) {
                    state.advance(event.seq, tools);
                }
            }
            SessionEventData::DeveloperMessage {
                header_seq: Some(header_seq),
                tool_changes: Some(change),
                ..
            } => {
                if change.is_empty() {
                    return;
                }
                let Some(header) = self.headers.get(header_seq) else {
                    return;
                };
                let route = header.route.clone();
                let tools = header.tools.clone();
                let state = self
                    .routes
                    .entry(route)
                    .or_insert_with(|| RouteState::new(*header_seq, &tools));
                if *header_seq == state.series_start {
                    // The cited header opens the series; its declarations are
                    // already the baseline, so replaying the diff would repeat
                    // names the baseline declares.
                    return;
                }
                let (folded, consistent) = state.apply_change(&tools, change);
                state.updates.push(ToolHistoryUpdate {
                    message_seq: event.seq,
                    header_seq: *header_seq,
                    added: change.added.clone(),
                    removed: change.removed.clone(),
                    tools: folded,
                    consistent,
                });
                for tool in &tools {
                    state.declared.insert(tool.name.clone(), tool.clone());
                }
            }
            _ => {}
        }
    }

    /// The latest exact declaration set for a route.
    #[must_use]
    pub fn active_schemas(&self, provider: &str, model: &str) -> Option<&[ToolSchema]> {
        self.routes
            .get(&ToolRoute {
                provider: provider.to_string(),
                model: model.to_string(),
            })
            .map(|state| state.active.as_slice())
    }

    /// A route's declaration history, including reconstructed updates.
    #[must_use]
    pub fn history(&self, provider: &str, model: &str) -> Option<ToolRouteHistory> {
        let route = ToolRoute {
            provider: provider.to_string(),
            model: model.to_string(),
        };
        self.routes.get(&route).map(|state| ToolRouteHistory {
            route,
            baseline: state.baseline.clone(),
            updates: state.updates.clone(),
            active: state.active.clone(),
            header_seq: state.header_seq,
        })
    }

    /// Routes that have a recorded declaration, in stable order.
    #[must_use]
    pub fn routes(&self) -> Vec<ToolRoute> {
        self.routes.keys().cloned().collect()
    }
}

/// The model-visible developer message for a recorded tool-set change.
#[must_use]
pub fn tool_set_change_message(change: &ToolSetChange, header_seq: EventSeq) -> Message {
    let names = |names: &[String]| {
        names
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut parts = Vec::new();
    if !change.added.is_empty() {
        parts.push(format!("added {}", names(&change.added)));
    }
    if !change.removed.is_empty() {
        parts.push(format!("removed {}", names(&change.removed)));
    }
    Message::new(
        MessageRole::Developer,
        MessageSource::System,
        vec![ContentBlock::text(format!(
            "Tool set changed: {}. The active tool declarations are recorded in request header #{header_seq}.",
            parts.join("; ")
        ))],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_session::{NewSessionEvent, RequestHeader};
    use aox_types::{StepId, TurnId};
    use serde_json::json;

    fn schema(name: &str, description: &str) -> ToolSchema {
        ToolSchema::new(name, description, json!({"type": "object"}))
    }

    fn header_event(
        seq: u64,
        provider: &str,
        model: &str,
        tools: &[ToolSchema],
        reason: RequestHeaderReason,
    ) -> SessionEvent {
        SessionEvent::materialize(
            NewSessionEvent::new(SessionEventData::RequestHeader {
                header: RequestHeader {
                    provider: provider.to_string(),
                    model: model.to_string(),
                    tools: tools.iter().map(|tool| tool.name.clone()).collect(),
                    params: json!({}),
                    context_window: None,
                    system_digest: None,
                    tools_digest: String::new(),
                    tool_schemas: tools.to_vec(),
                    route: None,
                },
                reason,
            }),
            EventSeq::new(seq),
        )
    }

    fn change_event(seq: u64, header_seq: u64, added: &[&str], removed: &[&str]) -> SessionEvent {
        let change = ToolSetChange {
            added: added.iter().map(|name| (*name).to_string()).collect(),
            removed: removed.iter().map(|name| (*name).to_string()).collect(),
        };
        let message = tool_set_change_message(&change, EventSeq::new(header_seq));
        SessionEvent::materialize(
            NewSessionEvent::visible(SessionEventData::DeveloperMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message,
                header_seq: Some(EventSeq::new(header_seq)),
                tool_changes: Some(change),
            }),
            EventSeq::new(seq),
        )
    }

    fn names(tools: &[ToolSchema]) -> Vec<String> {
        tools.iter().map(|tool| tool.name.clone()).collect()
    }

    #[test]
    fn a_route_history_reconstructs_additions_and_removals() {
        let search = schema("search", "Search");
        let fetch = schema("fetch", "Fetch");
        let events = vec![
            header_event(
                0,
                "mock",
                "m1",
                std::slice::from_ref(&search),
                RequestHeaderReason::Initial,
            ),
            header_event(
                5,
                "mock",
                "m1",
                &[search.clone(), fetch.clone()],
                RequestHeaderReason::ToolsChanged,
            ),
            change_event(6, 5, &["fetch"], &[]),
            header_event(
                7,
                "mock",
                "m1",
                std::slice::from_ref(&search),
                RequestHeaderReason::ToolsChanged,
            ),
            change_event(8, 7, &[], &["fetch"]),
        ];
        let projection = ToolHistoryProjection::from_events(&events);
        let history = projection.history("mock", "m1").expect("history");
        assert_eq!(names(&history.baseline), ["search"]);
        assert_eq!(history.updates.len(), 2);
        assert!(history.updates.iter().all(|update| update.consistent));
        assert_eq!(names(&history.updates[0].tools), ["search", "fetch"]);
        assert_eq!(names(&history.updates[1].tools), ["search"]);
        assert_eq!(names(&history.active), ["search"]);
        assert_eq!(names(&history.reconstructed()), ["search"]);
    }

    #[test]
    fn a_redeclared_schema_restarts_the_series() {
        let first = schema("search", "Search v1");
        let second = schema("search", "Search v2");
        let events = vec![
            header_event(
                0,
                "mock",
                "m1",
                std::slice::from_ref(&first),
                RequestHeaderReason::Initial,
            ),
            header_event(
                1,
                "mock",
                "m1",
                std::slice::from_ref(&second),
                RequestHeaderReason::ToolsChanged,
            ),
        ];
        let history = ToolHistoryProjection::from_events(&events)
            .history("mock", "m1")
            .expect("history");
        assert_eq!(names(&history.baseline), ["search"]);
        assert!(history.updates.is_empty());
        assert_eq!(history.baseline[0].description, "Search v2");
        assert_eq!(names(&history.reconstructed()), ["search"]);
    }

    #[test]
    fn an_unexplained_later_header_falls_back_to_active() {
        let search = schema("search", "Search");
        let fetch = schema("fetch", "Fetch");
        let events = vec![
            header_event(
                0,
                "mock",
                "m1",
                std::slice::from_ref(&search),
                RequestHeaderReason::Initial,
            ),
            header_event(
                5,
                "mock",
                "m1",
                &[search.clone(), fetch.clone()],
                RequestHeaderReason::ToolsChanged,
            ),
            change_event(6, 5, &["fetch"], &[]),
            header_event(
                7,
                "mock",
                "m1",
                std::slice::from_ref(&search),
                RequestHeaderReason::ToolsChanged,
            ),
        ];
        let history = ToolHistoryProjection::from_events(&events)
            .history("mock", "m1")
            .expect("history");
        assert_eq!(names(&history.active), ["search"]);
        assert_eq!(
            names(&history.reconstructed()),
            ["search"],
            "the last recorded change does not explain the latest header"
        );
    }

    #[test]
    fn an_inconsistent_change_falls_back_to_the_latest_header() {
        let search = schema("search", "Search");
        let fetch = schema("fetch", "Fetch");
        let events = vec![
            header_event(
                0,
                "mock",
                "m1",
                std::slice::from_ref(&search),
                RequestHeaderReason::Initial,
            ),
            header_event(
                5,
                "mock",
                "m1",
                &[search.clone(), fetch.clone()],
                RequestHeaderReason::ToolsChanged,
            ),
            // The cited header (the latest one) lacks gamma and still has
            // fetch, so the folded set contradicts the recorded change.
            change_event(6, 5, &["gamma"], &["fetch"]),
        ];
        let history = ToolHistoryProjection::from_events(&events)
            .history("mock", "m1")
            .expect("history");
        assert!(!history.updates[0].consistent);
        assert_eq!(names(&history.updates[0].tools), ["search"]);
        assert_eq!(names(&history.reconstructed()), ["search", "fetch"]);
    }

    #[test]
    fn a_change_citing_the_series_baseline_is_not_replayed() {
        let search = schema("search", "Search");
        let fetch = schema("fetch", "Fetch");
        let events = vec![
            header_event(
                0,
                "mock",
                "m1",
                std::slice::from_ref(&search),
                RequestHeaderReason::Initial,
            ),
            header_event(
                5,
                "mock",
                "m1",
                &[search.clone(), fetch.clone()],
                RequestHeaderReason::Compaction,
            ),
            change_event(6, 5, &["fetch"], &[]),
        ];
        let history = ToolHistoryProjection::from_events(&events)
            .history("mock", "m1")
            .expect("history");
        assert!(
            history.updates.is_empty(),
            "the new baseline already declares the change"
        );
        assert_eq!(names(&history.baseline), ["search", "fetch"]);
        assert_eq!(names(&history.reconstructed()), ["search", "fetch"]);
    }

    #[test]
    fn a_headerless_change_is_not_guessed() {
        let search = schema("search", "Search");
        let mut events = vec![header_event(
            0,
            "mock",
            "m1",
            std::slice::from_ref(&search),
            RequestHeaderReason::Initial,
        )];
        let change = ToolSetChange {
            added: Vec::new(),
            removed: vec!["search".to_string()],
        };
        let message = tool_set_change_message(&change, EventSeq::new(0));
        events.push(SessionEvent::materialize(
            NewSessionEvent::visible(SessionEventData::DeveloperMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message,
                header_seq: None,
                tool_changes: Some(change),
            }),
            EventSeq::new(1),
        ));
        let history = ToolHistoryProjection::from_events(&events)
            .history("mock", "m1")
            .expect("history");
        assert!(history.updates.is_empty());
        assert_eq!(names(&history.reconstructed()), ["search"]);
    }

    #[test]
    fn routes_are_folded_independently() {
        let search = schema("search", "Search");
        let fetch = schema("fetch", "Fetch");
        let events = vec![
            header_event(
                0,
                "mock",
                "m1",
                std::slice::from_ref(&search),
                RequestHeaderReason::Initial,
            ),
            header_event(
                1,
                "other",
                "m2",
                std::slice::from_ref(&fetch),
                RequestHeaderReason::Initial,
            ),
        ];
        let projection = ToolHistoryProjection::from_events(&events);
        assert_eq!(projection.routes().len(), 2);
        assert_eq!(
            names(&projection.history("mock", "m1").unwrap().active),
            ["search"]
        );
        assert_eq!(
            names(&projection.history("other", "m2").unwrap().active),
            ["fetch"]
        );
        assert!(projection.history("mock", "m2").is_none());
    }

    #[test]
    fn the_message_names_the_change_and_cites_the_header() {
        let change = ToolSetChange {
            added: vec!["fetch".to_string()],
            removed: vec!["search".to_string()],
        };
        let message = tool_set_change_message(&change, EventSeq::new(12));
        assert_eq!(message.role, MessageRole::Developer);
        assert_eq!(message.source, MessageSource::System);
        let text = message.text();
        assert!(text.contains("`fetch`"));
        assert!(text.contains("`search`"));
        assert!(text.contains("request header #12"));
    }
}
