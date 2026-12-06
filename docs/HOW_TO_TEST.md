# How to run and test Helios

## Prerequisites

| Need | Local default | Notes |
|---|---|---|
| PostgreSQL 18 | `localhost:5432`, role/database `helios` | database created on startup. A throwaway one: `docker run -d --name helios-dev-pg -e POSTGRES_USER=helios -e POSTGRES_PASSWORD=helios -e POSTGRES_DB=helios -p 127.0.0.1:55432:5432 postgres:18-alpine` |
| Rust ≥ 1.90, Node ≥ 22 | `export PATH="$HOME/.cargo/bin:$PATH"` | |
| Gravity, Singularity | `:50051`, `:8421` | not needed with the dev stack (below) |
| `jq`, `curl`, `python3` | | for the smoke test |

## Run

```bash
cp .env.example .env
cargo run -p helios-server -- gen-key          # put the value into HELIOS_SECRET_KEY
(cd web && npm install && npm run build)
cargo run -p helios-server -- serve            # http://127.0.0.1:8440
```

`serve` needs `HELIOS_SECRET_KEY` and `HELIOS_SNAKENET_TOKEN`.

### Without Gravity or Singularity

`scripts/dev-stack.sh` starts Helios next to in-process stand-ins (`fake-services`): a Gravity with
the Agent "Research Assistant" (access key `good-key`) and a Singularity kept in memory.
`scripts/mock-openai.py` is a scripted OpenAI-compatible model; add it as a Hugging Face provider
with base URL `http://127.0.0.1:8499/v1` and any token.

## Test

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace                          # no services needed
HELIOS_TEST_DATABASE_URL=postgres://helios:helios@localhost:55432/helios_test \
  scripts/test-live.sh                          # everything, including the #[ignore] tests
(cd web && npm run build)
scripts/check-protos.sh                         # vendored protos still match their sources
```

The live tests create and drop their own databases on that server. Everything that drives the whole
orchestrator is a live test, because it needs PostgreSQL; Gravity, Singularity, models and MCP
servers are in-process fakes there.

### Tests that need real accounts

Each is skipped unless its variables are set (add `--nocapture` to see "skipped").

| Test | Variables |
|---|---|
| real Gravity | `HELIOS_TEST_ACCESS_KEY`, `HELIOS_SNAKENET_TOKEN` |
| real Singularity (writes `helios-project-helios-test`) | `HELIOS_TEST_SINGULARITY=1` |
| Hugging Face | `HELIOS_TEST_HF_TOKEN`, `HELIOS_TEST_HF_MODEL` |
| Google AI Studio | `HELIOS_TEST_GOOGLE_API_KEY`, `HELIOS_TEST_GOOGLE_MODEL` |
| Claude Code CLI (uses its login) | `HELIOS_TEST_CLAUDE_BIN`, optional `HELIOS_TEST_CLAUDE_MODEL` |
| Codex CLI (uses its login) | `HELIOS_TEST_CODEX_BIN`, optional `HELIOS_TEST_CODEX_MODEL` |

## Upgrading a running stack

Projects need the newer neighbours: restart **Gravity** (gRPC `Identity`) and **Singularity** (gRPC
`DeleteDialog`, `DeleteProject`) before Helios. Against an older Gravity every chat answers 502.

## Smoke test

Against a running server (the dev stack, or a real one with `SMOKE_ACCESS_KEY` and `SMOKE_AGENT`):

```bash
scripts/dev-stack.sh &
scripts/smoke-test.sh
```

It starts the mock model itself, creates a temporary provider and restores the orchestrator
settings afterwards. It checks the system and admin endpoints, chat (stream and non-stream), a
COMPLEX run, traces, status/stop from the chat and, when the `openai` Python package is installed
(`SMOKE_PYTHON=/path/to/python`), the official client including a tool loop.

## Docker

```bash
docker build -t helios .                        # --build-arg INSTALL_CLIS=true for the CLIs
docker compose -f deploy/compose.yaml up
```
