# Helios

Multi-stage AI agent orchestrator and router for snakeNet.org, behind an **OpenAI-compatible chat
API**. Clients pick a Gravity Agent as the `model`; Helios plans the work with a configurable
orchestrator model, runs worker agents with MCP tools from Gravity, and answers in the Agent's
voice. Users group conversations into projects; each conversation has its own memory in Singularity.

> Status: iteration 1 implemented (phases 0–16 of
> [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md)). Not yet exercised against a real
> Gravity, Singularity or hosted model — see [docs/HOW_TO_TEST.md](docs/HOW_TO_TEST.md).

## Quick start

```bash
cp .env.example .env                              # set HELIOS_SECRET_KEY and HELIOS_SNAKENET_TOKEN
(cd web && npm install && npm run build)
cargo run -p helios-server -- serve               # http://127.0.0.1:8440
```

Then add a provider and models (Providers page), save the Orchestrator settings, and point any
OpenAI client at `http://127.0.0.1:8440/v1`. No neighbouring services at hand?
`scripts/dev-stack.sh` runs Helios against stand-ins.

## Documentation

| | |
|---|---|
| [CLAUDE.md](CLAUDE.md) | rules and decision log for contributors (human or AI) |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | system overview, data model, configuration |
| [docs/CHAT_API.md](docs/CHAT_API.md) | the OpenAI-compatible API |
| [docs/PROJECTS.md](docs/PROJECTS.md) | projects, conversations and their API |
| [docs/ORCHESTRATOR.md](docs/ORCHESTRATOR.md) | planning, plan validation, execution, status/stop |
| [docs/PROVIDERS.md](docs/PROVIDERS.md) | LLM providers, models, censored flag, quotas |
| [docs/INTEGRATIONS.md](docs/INTEGRATIONS.md) | Gravity, Singularity, MCP servers |
| [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md) | traces, decisions, metrics |
| [docs/DESIGN_GUIDELINE.md](docs/DESIGN_GUIDELINE.md) | SPA look and feel |
| [docs/IMPLEMENTATION_PLAN.md](docs/IMPLEMENTATION_PLAN.md) | build order |
| [docs/HOW_TO_TEST.md](docs/HOW_TO_TEST.md) | running, testing, Docker |
| [docs/spikes/](docs/spikes/) | what was learned about the CLIs, HF credits and Nebula |
| [docs/HELOIS_MASTERPROMPT.md](docs/HELOIS_MASTERPROMPT.md) | the original brief |
