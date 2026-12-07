//! Model picker state. Every row comes from the provider catalog view; the
//! picker holds no provider or model literals.

use aox_api::{ModelSelection, ModelStatus, ProviderCatalogView, ProviderStatus, SelectionView};

#[derive(Clone, Debug)]
pub struct ModelRow {
    pub provider_id: String,
    pub provider_name: String,
    pub provider_status: ProviderStatus,
    pub model_key: String,
    pub model_name: String,
    pub upstream_model: String,
    pub status: ModelStatus,
    pub context_window: u64,
    pub max_output_tokens: u32,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
}

impl ModelRow {
    #[must_use]
    pub fn selectable(&self) -> bool {
        self.status != ModelStatus::Unavailable && self.provider_status == ProviderStatus::Ready
    }
}

#[derive(Clone, Debug, Default)]
pub struct ModelPicker {
    pub filter: String,
    pub selected: usize,
    pub effort: Option<String>,
    rows: Vec<ModelRow>,
    visible: Vec<usize>,
}

impl ModelPicker {
    #[must_use]
    pub fn new(catalog: &ProviderCatalogView, selection: &SelectionView) -> Self {
        let mut picker = Self::default();
        picker.refresh(catalog, selection);
        picker
    }

    /// Rebuilds rows from the catalog and keeps the recorded selection when it
    /// is still present.
    pub fn refresh(&mut self, catalog: &ProviderCatalogView, selection: &SelectionView) {
        let current = selection
            .selected
            .clone()
            .or_else(|| selection.last_used.clone());
        self.rows = catalog
            .providers
            .iter()
            .flat_map(|provider| {
                let provider_id = provider.id.clone();
                let provider_name = provider.display_name.clone();
                let provider_status = provider.status.clone();
                provider.models.iter().map(move |model| ModelRow {
                    provider_id: provider_id.clone(),
                    provider_name: provider_name.clone(),
                    provider_status: provider_status.clone(),
                    model_key: model.key.clone(),
                    model_name: model.display_name.clone(),
                    upstream_model: model.model.clone(),
                    status: model.status.clone(),
                    context_window: model.context_window,
                    max_output_tokens: model.max_output_tokens,
                    efforts: model.reasoning_efforts.clone(),
                    default_effort: model.default_reasoning.clone(),
                })
            })
            .collect();
        self.apply_filter();
        if let Some(record) = &current {
            if let Some(index) = self.visible.iter().position(|index| {
                let row = &self.rows[*index];
                row.provider_id == record.provider_id && row.model_key == record.model_key
            }) {
                self.selected = index;
            }
            if self.effort.is_none() {
                self.effort = record.reasoning_effort.clone();
            }
        }
        self.ensure_effort();
    }

    #[must_use]
    pub fn rows(&self) -> &[ModelRow] {
        &self.rows
    }

    #[must_use]
    pub fn visible_indices(&self) -> &[usize] {
        &self.visible
    }

    pub fn visible_rows(&self) -> impl Iterator<Item = (usize, &ModelRow)> {
        self.visible
            .iter()
            .map(|index| (*index, &self.rows[*index]))
    }

    #[must_use]
    pub fn selected_row(&self) -> Option<&ModelRow> {
        self.visible
            .get(self.selected)
            .map(|index| &self.rows[*index])
    }

    #[must_use]
    pub fn selection(&self) -> Option<ModelSelection> {
        let row = self.selected_row()?;
        if !row.selectable() {
            return None;
        }
        Some(ModelSelection {
            provider: row.provider_id.clone(),
            model: row.model_key.clone(),
            reasoning_effort: self.effort.clone(),
        })
    }

    pub fn select_visible(&mut self, index: usize) {
        if index < self.visible.len() {
            self.selected = index;
            self.effort = None;
            self.ensure_effort();
        }
    }

    pub fn move_by(&mut self, delta: isize) {
        let len = self.visible.len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = self.selected as isize + delta;
        self.selected = next.clamp(0, len as isize - 1) as usize;
        self.effort = None;
        self.ensure_effort();
    }

    pub fn home(&mut self) {
        self.selected = 0;
        self.effort = None;
        self.ensure_effort();
    }

    pub fn end(&mut self) {
        self.selected = self.visible.len().saturating_sub(1);
        self.effort = None;
        self.ensure_effort();
    }

    pub fn push_char(&mut self, character: char) {
        self.filter.push(character);
        self.apply_filter();
    }

    pub fn backspace(&mut self) {
        self.filter.pop();
        self.apply_filter();
    }

    pub fn cycle_effort(&mut self, delta: isize) {
        let Some(row) = self.selected_row() else {
            return;
        };
        if row.efforts.is_empty() {
            self.effort = None;
            return;
        }
        let current = self
            .effort
            .as_ref()
            .and_then(|effort| row.efforts.iter().position(|value| value == effort))
            .unwrap_or(0);
        let len = row.efforts.len() as isize;
        let next = (current as isize + delta).rem_euclid(len) as usize;
        self.effort = Some(row.efforts[next].clone());
    }

    fn ensure_effort(&mut self) {
        let Some(row) = self.selected_row() else {
            self.effort = None;
            return;
        };
        if row.efforts.is_empty() {
            self.effort = None;
            return;
        }
        let supported = self
            .effort
            .as_ref()
            .is_some_and(|effort| row.efforts.iter().any(|value| value == effort));
        if !supported {
            self.effort = row
                .default_effort
                .clone()
                .filter(|effort| row.efforts.iter().any(|value| value == effort))
                .or_else(|| row.efforts.first().cloned());
        }
    }

    fn apply_filter(&mut self) {
        let query = self.filter.trim().to_lowercase();
        let mut matches = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                query.is_empty()
                    || row.model_name.to_lowercase().contains(&query)
                    || row.model_key.to_lowercase().contains(&query)
                    || row.upstream_model.to_lowercase().contains(&query)
                    || row.provider_name.to_lowercase().contains(&query)
                    || row.provider_id.to_lowercase().contains(&query)
            })
            .map(|(index, row)| {
                let prefix = query.is_empty()
                    || row.model_name.to_lowercase().starts_with(&query)
                    || row.model_key.to_lowercase().starts_with(&query)
                    || row.upstream_model.to_lowercase().starts_with(&query);
                (u8::from(!prefix), index)
            })
            .collect::<Vec<_>>();
        matches.sort_by_key(|(rank, index)| (*rank, *index));
        self.visible = matches.into_iter().map(|(_, index)| index).collect();
        self.selected = self.selected.min(self.visible.len().saturating_sub(1));
        self.ensure_effort();
    }
}

#[cfg(test)]
mod tests {
    use aox_api::{
        ModelPriceView, ModelStatus, ModelView, ProviderCatalogView, ProviderStatus, ProviderView,
        SelectionView,
    };

    use super::*;

    fn catalog() -> ProviderCatalogView {
        ProviderCatalogView {
            default: None,
            fallback: None,
            failures: Vec::new(),
            providers: vec![
                ProviderView {
                    id: "work".to_string(),
                    display_name: "Work".to_string(),
                    kind: "anthropic".to_string(),
                    base_url: None,
                    auth: aox_api::ProviderAuth::None,
                    status: ProviderStatus::Ready,
                    credential: aox_api::CredentialInfo::default(),
                    models: vec![
                        model("sonnet", "Sonnet", 200_000, true),
                        model("haiku", "Haiku", 200_000, true),
                    ],
                },
                ProviderView {
                    id: "local".to_string(),
                    display_name: "Local".to_string(),
                    kind: "openai-compatible".to_string(),
                    base_url: None,
                    auth: aox_api::ProviderAuth::None,
                    status: ProviderStatus::Ready,
                    credential: aox_api::CredentialInfo::default(),
                    models: vec![model("coder", "Coder", 131_072, false)],
                },
            ],
        }
    }

    fn model(key: &str, name: &str, window: u64, vision: bool) -> ModelView {
        ModelView {
            key: key.to_string(),
            model: format!("{key}-upstream"),
            display_name: name.to_string(),
            context_window: window,
            max_output_tokens: 8_192,
            image_input: vision,
            reasoning_efforts: vec!["low".to_string(), "high".to_string()],
            default_reasoning: Some("low".to_string()),
            price: Some(ModelPriceView {
                input: 1.0,
                output: 2.0,
                cache_write: 0.0,
                cache_read: 0.0,
            }),
            status: ModelStatus::Available,
            source: aox_api::ModelSource::Config,
        }
    }

    #[test]
    fn rows_come_from_the_catalog_and_filter_locally() {
        let catalog = catalog();
        let mut picker = ModelPicker::new(&catalog, &SelectionView::default());
        assert_eq!(picker.rows().len(), 3);
        picker.push_char('c');
        assert_eq!(picker.visible_rows().count(), 1);
        let row = picker.selected_row().unwrap();
        assert_eq!(row.model_key, "coder");
        assert_eq!(
            picker.selection().unwrap(),
            ModelSelection {
                provider: "local".to_string(),
                model: "coder".to_string(),
                reasoning_effort: Some("low".to_string()),
            }
        );
    }

    #[test]
    fn prefix_matches_sort_before_substring_matches() {
        let catalog = catalog();
        let mut picker = ModelPicker::new(&catalog, &SelectionView::default());
        picker.push_char("ne".chars().next().unwrap());
        let row = picker.selected_row().unwrap();
        assert_eq!(row.model_key, "sonnet");
        picker.backspace();
        picker.push_char('d');
        assert_eq!(picker.selected_row().unwrap().model_key, "coder");
    }

    #[test]
    fn effort_cycles_within_the_selected_model() {
        let catalog = catalog();
        let mut picker = ModelPicker::new(&catalog, &SelectionView::default());
        picker.cycle_effort(1);
        assert_eq!(picker.effort.as_deref(), Some("high"));
        picker.cycle_effort(1);
        assert_eq!(picker.effort.as_deref(), Some("low"));
    }

    #[test]
    fn unavailable_models_do_not_produce_a_selection() {
        let mut catalog = catalog();
        catalog.providers[0].models[0].status = ModelStatus::Unavailable;
        let picker = ModelPicker::new(&catalog, &SelectionView::default());
        let row = picker.selected_row().unwrap();
        assert_eq!(row.model_key, "sonnet");
        assert!(!row.selectable());
        assert!(picker.selection().is_none());
    }
}
