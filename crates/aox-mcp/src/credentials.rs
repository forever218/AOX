//! Credential resolution for MCP configuration values.

use aox_credentials::{default_provider, CredentialProvider, CredentialRef};

/// Expands `${credential:NAME}` placeholders through the process store.
pub(crate) fn expand_templates(input: &str) -> Result<String, String> {
    expand_templates_with(input, default_provider().as_ref())
}

pub(crate) fn expand_templates_with(
    input: &str,
    provider: &dyn CredentialProvider,
) -> Result<String, String> {
    aox_credentials::expand_references(input, provider).map_err(|error| error.to_string())
}

/// Resolves an environment-variable-shaped name through the store's layers:
/// stored value, launch environment, project `.env`, then home `.env`.
pub(crate) fn resolve_variable(name: &str) -> Result<String, String> {
    let reference = CredentialRef::new(name.to_string())
        .map_err(|_| format!("invalid credential reference {name}"))?;
    match default_provider().resolve(&reference) {
        Ok(Some(resolved)) => Ok(resolved.value.expose().to_string()),
        Ok(None) => Err(format!("credential {name} is not set")),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_credentials::MemoryCredentialStore;

    #[test]
    fn credential_templates_expand_and_fail_closed() {
        let store = MemoryCredentialStore::new();
        store
            .set(
                &CredentialRef::new("AOX_MCP_TEMPLATE_TEST").unwrap(),
                "secret",
            )
            .unwrap();
        assert_eq!(
            expand_templates_with("x ${credential:AOX_MCP_TEMPLATE_TEST} y", &store).unwrap(),
            "x secret y"
        );
        assert!(expand_templates_with("${credential:AOX_MCP_MISSING_TEST_XYZ}", &store).is_err());
        assert!(expand_templates_with("${credential:}", &store).is_err());
        assert!(expand_templates_with("${credential:bad-name}", &store).is_err());
    }
}
