//! Locale loading and message lookup.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use unic_langid::LanguageIdentifier;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Locale {
    #[default]
    EnUs,
    ZhCn,
    /// Test-only locale: English wrapped in markers to expose truncation.
    Pseudo,
}

impl Locale {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EnUs => "en-US",
            Self::ZhCn => "zh-CN",
            Self::Pseudo => "en-XA",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("zh-CN") || value.eq_ignore_ascii_case("zh") {
            Self::ZhCn
        } else if value.eq_ignore_ascii_case("pseudo") || value.eq_ignore_ascii_case("en-XA") {
            Self::Pseudo
        } else {
            Self::EnUs
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum I18nError {
    #[error("locale resource is invalid: {0}")]
    Resource(String),
    #[error("locale key parity mismatch: {0}")]
    Parity(String),
}

pub struct I18n {
    locale: Locale,
    bundle: FluentBundle<FluentResource>,
    pseudo: bool,
}

impl I18n {
    pub fn new(locale: Locale) -> Result<Self, I18nError> {
        let (language, text) = match locale {
            Locale::EnUs | Locale::Pseudo => {
                ("en-US", include_str!("../../../locales/en-US/main.ftl"))
            }
            Locale::ZhCn => ("zh-CN", include_str!("../../../locales/zh-CN/main.ftl")),
        };
        let language: LanguageIdentifier =
            language
                .parse()
                .map_err(|error: unic_langid::LanguageIdentifierError| {
                    I18nError::Resource(error.to_string())
                })?;
        let resource = FluentResource::try_new(text.to_string())
            .map_err(|(_, errors)| I18nError::Resource(format!("{errors:?}")))?;
        let mut bundle = FluentBundle::new(vec![language]);
        bundle.set_use_isolating(false);
        bundle
            .add_resource(resource)
            .map_err(|errors| I18nError::Resource(format!("{errors:?}")))?;
        Ok(Self {
            locale,
            bundle,
            pseudo: locale == Locale::Pseudo,
        })
    }

    #[must_use]
    pub fn locale(&self) -> Locale {
        self.locale
    }

    pub fn set_locale(&mut self, locale: Locale) -> Result<(), I18nError> {
        *self = Self::new(locale)?;
        Ok(())
    }

    pub fn text(&self, id: &str) -> String {
        self.text_args(id, &[])
    }

    pub fn text_args(&self, id: &str, args: &[(&str, &str)]) -> String {
        let Some(message) = self.bundle.get_message(id) else {
            return id.to_string();
        };
        let Some(pattern) = message.value() else {
            return id.to_string();
        };
        let mut bundle_args = FluentArgs::new();
        for (name, value) in args {
            bundle_args.set(*name, FluentValue::from(*value));
        }
        let args = (!args.is_empty()).then_some(&bundle_args);
        let text = self
            .bundle
            .format_pattern(pattern, args, &mut Vec::new())
            .to_string();
        if self.pseudo {
            format!(">>{text}<<")
        } else {
            text
        }
    }

    pub fn validate_parity() -> Result<(), I18nError> {
        let en = keys(include_str!("../../../locales/en-US/main.ftl"))?;
        let zh = keys(include_str!("../../../locales/zh-CN/main.ftl"))?;
        if en != zh {
            return Err(I18nError::Parity(format!(
                "missing in zh-CN: {:?}; missing in en-US: {:?}",
                en.difference(&zh).collect::<Vec<_>>(),
                zh.difference(&en).collect::<Vec<_>>()
            )));
        }
        Ok(())
    }
}

fn keys(text: &str) -> Result<BTreeSet<String>, I18nError> {
    let mut keys = BTreeSet::new();
    for line in text.lines() {
        if line.starts_with(char::is_whitespace) || line.trim_start().starts_with('#') {
            continue;
        }
        if let Some((id, _)) = line.split_once('=') {
            let id = id.trim();
            if !id.is_empty() {
                keys.insert(id.to_string());
            }
        }
    }
    Ok(keys)
}
