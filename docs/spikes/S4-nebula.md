# Spike S4 — Resolving `${Nebula.<Tool>.<Key>}` through Nebula

Read on 2026-12-04 from `nebula/docs/api.md` and `gravity/src/gravity/mcp_tools.py`; nothing was
called.

## What exists

- Gravity defines the syntax and states that Nebula, not Gravity, resolves it
  (`${Nebula.MyMCPTool.AccessKey}`).
- Nebula's vault API reads one value: `GET /vault/secret?key=<name>&environment=<name>` with a
  **project** access key (`Authorization: Bearer nbv_…`). `GET /vault/project` names the project a
  key belongs to. Unknown keys answer `404`.

## Why `NebulaSecretResolver` is not implemented yet

Two things need an owner's decision; neither can be read from the code:

1. **Mapping.** What is `<Tool>` in Nebula terms — a project, a key prefix? Which environment?
2. **Trust.** Helios plans with the caller's key, so a caller sees their own MCP Tools. A Tool body
   chooses both the placeholder and the server URL: resolving it hands the secret to whoever wrote
   the body. Helios therefore refuses placeholders in **private** MCP Tools, but anyone allowed to
   publish an `internal` or `public` MCP Tool can still reference any secret Helios can resolve.
   A real vault widens what is reachable.

## Interface sketch

```rust
pub struct NebulaSecretResolver {
    url: String,                               // HELIOS_NEBULA_URL
    environment: String,                       // HELIOS_NEBULA_ENVIRONMENT
    keys: HashMap<String /* project */, Secret>, // discovered via GET /vault/project
}

#[async_trait]
impl SecretResolver for NebulaSecretResolver {
    async fn resolve(&self, tool: &str, key: &str) -> Option<String>;
    // proposal: tool = Nebula project, key = key name in `environment`
}
```

Wire it in `Dependencies::from_config`; no caller changes. Before that, consider restricting which
secrets a Tool may reference (for example an allowlist of `(secret, server host)` pairs).
