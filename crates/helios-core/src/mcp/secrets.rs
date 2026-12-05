//! Resolution of `${Nebula.<Tool>.<Key>}` placeholders. Until a Nebula client exists (spike S4),
//! values come from `HELIOS_NEBULA__<TOOL>__<KEY>` environment variables.

use std::collections::HashMap;

use async_trait::async_trait;

#[async_trait]
pub trait SecretResolver: Send + Sync {
    async fn resolve(&self, tool: &str, key: &str) -> Option<String>;

    /// Values known without a lookup. They are redacted from everything a run stores, even when
    /// the run never mounts the server that uses them.
    fn known_values(&self) -> Vec<String> {
        Vec::new()
    }
}

const PREFIX: &str = "HELIOS_NEBULA__";

/// A snapshot of the `HELIOS_NEBULA__*` variables.
pub struct EnvSecretResolver {
    variables: HashMap<String, String>,
}

/// `Jira`, `api.token` → `HELIOS_NEBULA__JIRA__API__TOKEN`; characters an environment variable
/// cannot carry become `_`.
pub fn variable_name(tool: &str, key: &str) -> String {
    let part = |s: &str| {
        s.replace('.', "__")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
            .collect::<String>()
    };
    format!("{PREFIX}{}__{}", part(tool), part(key))
}

impl EnvSecretResolver {
    pub fn new() -> Self {
        Self::from_variables(std::env::vars())
    }

    pub fn from_variables(variables: impl IntoIterator<Item = (String, String)>) -> Self {
        Self { variables: variables.into_iter().filter(|(k, v)| k.starts_with(PREFIX) && !v.is_empty()).collect() }
    }
}

impl Default for EnvSecretResolver {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SecretResolver for EnvSecretResolver {
    async fn resolve(&self, tool: &str, key: &str) -> Option<String> {
        self.variables.get(&variable_name(tool, key)).cloned()
    }

    fn known_values(&self) -> Vec<String> {
        self.variables.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_names() {
        assert_eq!(variable_name("Jira", "Token"), "HELIOS_NEBULA__JIRA__TOKEN");
        assert_eq!(variable_name("my-tool", "api.key"), "HELIOS_NEBULA__MY_TOOL__API__KEY");
    }

    #[test]
    fn only_prefixed_variables_are_secrets() {
        let resolver = EnvSecretResolver::from_variables([
            ("HELIOS_NEBULA__A__B".to_string(), "value".to_string()),
            ("PATH".to_string(), "/bin".to_string()),
        ]);
        assert_eq!(resolver.known_values(), ["value"]);
    }
}
