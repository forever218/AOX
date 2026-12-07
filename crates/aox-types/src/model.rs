//! Static model capabilities and request defaults.

/// Context window used when a model is not in the catalog and the user did not
/// configure one.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;

/// Output budget used when a model is not in the catalog and the user did not
/// configure one. Large enough for a normal agent turn.
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 8_192;

/// A provider/model route selected by a user or configuration.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelSelection {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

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

/// Advisory USD prices per million tokens. Unknown models report no cost.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelPrice {
    pub input_per_million: f64,
    pub output_per_million: f64,
    pub cache_write_per_million: f64,
    pub cache_read_per_million: f64,
}

impl ModelPrice {
    #[must_use]
    pub fn cost(&self, usage: &crate::TokenUsage) -> f64 {
        (usage.input_tokens as f64 * self.input_per_million
            + usage.output_tokens as f64 * self.output_per_million
            + usage.cache_creation_input_tokens as f64 * self.cache_write_per_million
            + usage.cache_read_input_tokens as f64 * self.cache_read_per_million)
            / 1_000_000.0
    }
}

/// Prices for catalog models. They are advisory and used only for the local
/// cost estimate; the provider invoice remains authoritative.
pub const MODEL_PRICES: &[(&str, ModelPrice)] = &[
    (
        "claude-fable-5-2",
        ModelPrice {
            input_per_million: 10.0,
            output_per_million: 50.0,
            cache_write_per_million: 12.5,
            cache_read_per_million: 1.0,
        },
    ),
    (
        "claude-opus-5-5",
        ModelPrice {
            input_per_million: 5.0,
            output_per_million: 25.0,
            cache_write_per_million: 6.25,
            cache_read_per_million: 0.5,
        },
    ),
    (
        "claude-sonnet-5-5",
        ModelPrice {
            input_per_million: 3.0,
            output_per_million: 15.0,
            cache_write_per_million: 3.75,
            cache_read_per_million: 0.3,
        },
    ),
    (
        "claude-haiku-5-5",
        ModelPrice {
            input_per_million: 1.0,
            output_per_million: 5.0,
            cache_write_per_million: 1.25,
            cache_read_per_million: 0.1,
        },
    ),
    (
        "deepseek-flash",
        ModelPrice {
            input_per_million: 0.28,
            output_per_million: 0.42,
            cache_write_per_million: 0.28,
            cache_read_per_million: 0.028,
        },
    ),
    (
        "deepseek-v4-pro",
        ModelPrice {
            input_per_million: 0.56,
            output_per_million: 1.68,
            cache_write_per_million: 0.56,
            cache_read_per_million: 0.056,
        },
    ),
];

#[must_use]
pub fn model_price(model: &str) -> Option<ModelPrice> {
    MODEL_PRICES
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(model))
        .map(|(_, price)| *price)
}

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

/// Resolves short model aliases (`opus`, `sonnet`, `haiku`, `fable`, `flash`, `pro`)
/// into their canonical catalog model identifier. Unrecognized strings are
/// returned trimmed as-is.
#[must_use]
pub fn resolve_model_alias(model_or_alias: &str) -> &str {
    let trimmed = model_or_alias.trim();
    let base = trimmed
        .split_once('[')
        .map_or(trimmed, |(prefix, _)| prefix.trim());
    if base.eq_ignore_ascii_case("opus") {
        "claude-opus-5-5"
    } else if base.eq_ignore_ascii_case("sonnet") {
        "claude-sonnet-5-5"
    } else if base.eq_ignore_ascii_case("haiku") {
        "claude-haiku-5-5"
    } else if base.eq_ignore_ascii_case("fable") {
        "claude-fable-5-2"
    } else if base.eq_ignore_ascii_case("flash") {
        "deepseek-flash"
    } else if base.eq_ignore_ascii_case("pro") || base.eq_ignore_ascii_case("reasoner") {
        "deepseek-v4-pro"
    } else {
        trimmed
    }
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
        let price = model_price("claude-sonnet-5-5").unwrap();
        let usage = crate::TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_creation_input_tokens: 1_000_000,
            cache_read_input_tokens: 1_000_000,
            reasoning_tokens: 0,
        };
        assert!((price.cost(&usage) - 22.05).abs() < 1e-9);
        assert!(model_price("not-a-model").is_none());
        assert_eq!(model_context_window("deepseek-flash"), 1_048_576);
    }
}
