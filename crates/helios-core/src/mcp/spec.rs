//! A Gravity "MCP Tool" body describes one MCP **server**. This module normalises the accepted
//! shapes and fills `${Nebula.<Tool>.<Key>}` placeholders (docs/INTEGRATIONS.md §4).
//!
//! Anything unclear is "not mountable" with a reason the planner can read.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Map, Value};

use super::secrets::SecretResolver;

#[derive(Clone, PartialEq, Eq)]
pub enum Transport {
    Http { url: String, headers: BTreeMap<String, String> },
    Stdio { command: String, args: Vec<String>, env: BTreeMap<String, String> },
}

/// A mountable server. `Debug` never shows headers, arguments or environment: they carry secrets.
#[derive(Clone, PartialEq, Eq)]
pub struct McpServerSpec {
    /// The Gravity MCP Tool name.
    pub name: String,
    pub transport: Transport,
}

impl McpServerSpec {
    pub fn transport_kind(&self) -> &'static str {
        match self.transport {
            Transport::Http { .. } => "streamable-http",
            Transport::Stdio { .. } => "stdio",
        }
    }
}

impl fmt::Debug for McpServerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "McpServerSpec({:?}, {})", self.name, self.transport_kind())
    }
}

fn string_map(object: &Map<String, Value>, key: &str) -> Result<BTreeMap<String, String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) => Ok((k.clone(), s.clone())),
                _ => Err(format!("{key}.{k} must be a string")),
            })
            .collect(),
        Some(_) => Err(format!("{key} must be an object of strings")),
    }
}

fn server(object: &Map<String, Value>, allow_stdio: bool) -> Result<Transport, String> {
    let kind = object.get("type").or_else(|| object.get("transport")).and_then(Value::as_str);
    if let Some(url) = object.get("url").and_then(Value::as_str) {
        match kind {
            None | Some("http" | "streamable-http" | "streamable_http" | "streamableHttp") => {}
            Some("sse") => return Err("the legacy SSE transport is not supported; use streamable HTTP".into()),
            Some(other) => return Err(format!("unknown transport type {other:?}")),
        }
        if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("${")) {
            return Err("url must be http(s)".into());
        }
        return Ok(Transport::Http { url: url.to_string(), headers: string_map(object, "headers")? });
    }
    if let Some(command) = object.get("command").and_then(Value::as_str) {
        if !allow_stdio {
            return Err("it starts a local process (stdio), which is disabled (HELIOS_MCP_ALLOW_STDIO)".into());
        }
        let args = match object.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| v.as_str().map(str::to_string).ok_or_else(|| "args must be strings".to_string()))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("args must be an array".into()),
        };
        return Ok(Transport::Stdio { command: command.to_string(), args, env: string_map(object, "env")? });
    }
    Err("unknown server shape: expected `url` or `command`".into())
}

/// Normalise a body into one server, placeholders still in place.
pub fn normalize(name: &str, body: &str, allow_stdio: bool) -> Result<McpServerSpec, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "the body is not valid JSON".to_string())?;
    let mut object = value.as_object().ok_or("the body is not a JSON object")?;
    if let Some(servers) = object.get("mcpServers") {
        let servers = servers.as_object().ok_or("mcpServers must be an object")?;
        if servers.len() != 1 {
            return Err(format!("ambiguous: mcpServers has {} entries, expected exactly one", servers.len()));
        }
        object = servers.values().next().and_then(Value::as_object).ok_or("the server entry must be an object")?;
    }
    Ok(McpServerSpec { name: name.to_string(), transport: server(object, allow_stdio)? })
}

/// Replace every `${…}` of `text`; only Nebula references can be resolved (never the host's
/// environment).
async fn fill(text: &str, resolver: &dyn SecretResolver, used: &mut Vec<String>) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let Some(length) = rest[start..].find('}') else { break };
        out.push_str(&rest[..start]);
        let reference = &rest[start + 2..start + length];
        let value = match reference.strip_prefix("Nebula.").and_then(|r| r.split_once('.')) {
            Some((tool, key)) if !tool.is_empty() && !key.is_empty() => resolver.resolve(tool, key).await,
            _ => None,
        };
        let value = value.ok_or_else(|| format!("unresolved placeholder ${{{reference}}}"))?;
        used.push(value.clone());
        out.push_str(&value);
        rest = &rest[start + length + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Resolve all placeholders. Also returns the secret values used, for the redactor.
pub async fn resolve(
    spec: McpServerSpec,
    resolver: &dyn SecretResolver,
) -> Result<(McpServerSpec, Vec<String>), String> {
    let mut used = Vec::new();
    let transport = match spec.transport {
        Transport::Http { url, headers } => {
            let url = fill(&url, resolver, &mut used).await?;
            let mut filled = BTreeMap::new();
            for (name, value) in headers {
                filled.insert(name, fill(&value, resolver, &mut used).await?);
            }
            Transport::Http { url, headers: filled }
        }
        Transport::Stdio { command, args, env } => {
            let mut filled_args = Vec::new();
            for arg in args {
                filled_args.push(fill(&arg, resolver, &mut used).await?);
            }
            let mut filled_env = BTreeMap::new();
            for (name, value) in env {
                filled_env.insert(name, fill(&value, resolver, &mut used).await?);
            }
            Transport::Stdio { command, args: filled_args, env: filled_env }
        }
    };
    Ok((McpServerSpec { name: spec.name, transport }, used))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::secrets::EnvSecretResolver;

    fn resolver() -> EnvSecretResolver {
        EnvSecretResolver::from_variables([("HELIOS_NEBULA__JIRA__TOKEN".to_string(), "jira-secret".to_string())])
    }

    #[test]
    fn accepted_shapes() {
        for body in [
            r#"{"mcpServers":{"j":{"url":"https://x/mcp"}}}"#,
            r#"{"type":"streamable-http","url":"https://x/mcp","headers":{"A":"b"}}"#,
            r#"{"type":"http","url":"http://x/mcp"}"#,
            r#"{"url":"http://x/mcp"}"#,
        ] {
            assert_eq!(normalize("j", body, false).unwrap().transport_kind(), "streamable-http", "{body}");
        }
        let stdio = r#"{"command":"uvx","args":["mcp-git"],"env":{"T":"v"}}"#;
        assert_eq!(normalize("g", stdio, true).unwrap().transport_kind(), "stdio");
    }

    #[test]
    fn rejected_shapes_say_why() {
        for (body, why) in [
            ("not json", "valid JSON"),
            ("[1]", "JSON object"),
            (r#"{"mcpServers":{"a":{"url":"http://a"},"b":{"url":"http://b"}}}"#, "ambiguous"),
            (r#"{"mcpServers":{}}"#, "ambiguous"),
            (r#"{"type":"sse","url":"http://x"}"#, "SSE"),
            (r#"{"type":"grpc","url":"http://x"}"#, "unknown transport"),
            (r#"{"url":"file:///etc/passwd"}"#, "http"),
            (r#"{"command":"uvx"}"#, "disabled"),
            (r#"{"hello":1}"#, "unknown server shape"),
            (r#"{"url":"http://x","headers":{"A":1}}"#, "must be a string"),
        ] {
            let error = normalize("x", body, false).unwrap_err();
            assert!(error.contains(why), "{body}: {error}");
        }
    }

    #[tokio::test]
    async fn only_nebula_placeholders_are_filled() {
        let spec = normalize(
            "j",
            r#"{"url":"https://x/mcp","headers":{"Authorization":"Bearer ${Nebula.Jira.Token}"}}"#,
            false,
        )
        .unwrap();
        let (filled, used) = resolve(spec, &resolver()).await.unwrap();
        let Transport::Http { headers, .. } = &filled.transport else { panic!() };
        assert_eq!(headers["Authorization"], "Bearer jira-secret");
        assert_eq!(used, ["jira-secret"]);
        assert!(!format!("{filled:?}").contains("jira-secret"));

        for body in [r#"{"url":"http://x/${Nebula.Jira.Other}"}"#, r#"{"url":"http://x/${HOME}"}"#] {
            let error = resolve(normalize("j", body, false).unwrap(), &resolver()).await.unwrap_err();
            assert!(error.starts_with("unresolved placeholder"), "{error}");
        }
    }
}
