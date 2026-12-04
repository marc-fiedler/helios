# Helios

Multi-stage AI agent orchestrator and router for snakeNet.org, behind an **OpenAI-compatible chat
API**. Clients pick a Gravity Agent as the `model`; Helios plans the work with a configurable
orchestrator model, runs worker agents with MCP tools from Gravity, and answers in the Agent's
voice. Chat history is stored per project in Singularity.

> Status: design phase. The documentation describes the target; implementation follows
> [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md).

## Documentation

| | |
|---|---|
| [CLAUDE.md](CLAUDE.md) | rules and decision log for contributors (human or AI) |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | system overview, data model, configuration |
| [docs/CHAT_API.md](docs/CHAT_API.md) | the OpenAI-compatible API |
| [docs/ORCHESTRATOR.md](docs/ORCHESTRATOR.md) | planning, plan validation, execution, status/stop |
| [docs/PROVIDERS.md](docs/PROVIDERS.md) | LLM providers, models, censored flag, quotas |
| [docs/INTEGRATIONS.md](docs/INTEGRATIONS.md) | Gravity, Singularity, MCP servers |
| [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md) | traces, decisions, metrics |
| [docs/DESIGN_GUIDELINE.md](docs/DESIGN_GUIDELINE.md) | SPA look and feel |
| [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md) | build order |
| [docs/HELOIS_MASTERPROMPT.md](docs/HELOIS_MASTERPROMPT.md) | the original brief |
