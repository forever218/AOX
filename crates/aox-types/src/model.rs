//! Static model capabilities and request defaults.

/// Context window used when a model is not in the catalog and the user did not
/// configure one.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;

/// Output budget used when a model is not in the catalog and the user did not
/// configure one. Large enough for a normal agent turn.
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8_192;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModelInfo {
    pub id: &'static str,
    pub context_window: u64,
    pub max_output_tokens: u32,
    pub image_input: bool,
    pub reasoning_efforts: &'static [&'static str],
    pub default_reasoning: Option<&'static str>,
}

/// Advisory capabilities for known models. Unknown models resolve to the
/// defaults above rather than being rejected.
pub const MODEL_CATALOG: &[ModelInfo] = &[
    ModelInfo {
        id: "claude-fable-5-2",
        context_window: 200_000,
        max_output_tokens: 32_000,
        image_input: true,
        reasoning_efforts: &["low", "medium", "high"],
        default_reasoning: Some("high"),
    },
    ModelInfo {
        id: "claude-opus-5-5",
        context_window: 200_000,
        max_output_tokens: 32_000,
        image_input: true,
        reasoning_efforts: &["low", "medium", "high"],
        default_reasoning: Some("high"),
    },
    ModelInfo {
        id: "claude-sonnet-5-5",
        context_window: 200_000,
        max_output_tokens: 16_000,
        image_input: true,
        reasoning_efforts: &["low", "medium", "high"],
        default_reasoning: Some("medium"),
    },
    ModelInfo {
        id: "claude-haiku-5-5",
        context_window: 200_000,
        max_output_tokens: 8_192,
        image_input: true,
        reasoning_efforts: &["low", "medium"],
        default_reasoning: Some("low"),
    },
    ModelInfo {
        id: "deepseek-flash",
        context_window: 1_048_576,
        max_output_tokens: 8_192,
        image_input: true,
        reasoning_efforts: &["low", "high", "max"],
        default_reasoning: Some("high"),
    },
    ModelInfo {
        id: "deepseek-v4-pro",
        context_window: 1_048_576,
        max_output_tokens: 16_384,
        image_input: false,
        reasoning_efforts: &["low", "high", "max"],
        default_reasoning: Some("high"),
    },
];

#[must_use]
pub fn model_info(model: &str) -> Option<&'static ModelInfo> {
    MODEL_CATALOG
        .iter()
        .find(|info| info.id.eq_ignore_ascii_case(model))
}

#[must_use]
pub fn model_context_window(model: &str) -> u64 {
    model_info(model).map_or(DEFAULT_CONTEXT_WINDOW, |info| info.context_window)
}

#[must_use]
pub fn model_max_output_tokens(model: &str) -> u32 {
    model_info(model).map_or(DEFAULT_MAX_OUTPUT_TOKENS, |info| info.max_output_tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_models_resolve_and_unknown_models_get_defaults() {
        let sonnet = model_info("claude-sonnet-5-5").expect("catalog entry");
        assert_eq!(sonnet.max_output_tokens, 16_000);
        assert!(sonnet.image_input);
        assert_eq!(sonnet.default_reasoning, Some("medium"));
        assert_eq!(
            model_info("CLAUDE-SONNET-5-5").map(|info| info.id),
            Some("claude-sonnet-5-5")
        );
        assert!(model_info("not-a-model").is_none());
        assert_eq!(model_context_window("not-a-model"), DEFAULT_CONTEXT_WINDOW);
        assert_eq!(
            model_max_output_tokens("not-a-model"),
            DEFAULT_MAX_OUTPUT_TOKENS
        );
        assert_eq!(model_context_window("deepseek-flash"), 1_048_576);
    }
}
