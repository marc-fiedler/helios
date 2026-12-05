# syntax=docker/dockerfile:1
# Helios in one image: the Rust server and the built SPA.
#
#   docker build -t helios .
#   docker build -t helios --build-arg INSTALL_CLIS=true .   # with the claude and codex CLIs

FROM node:24-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1-bookworm AS server
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY migrations/ migrations/
RUN cargo build --release --locked -p helios-server

FROM node:24-bookworm-slim
# The CLI provider kinds need their binaries; their login state (or an API key stored as the
# provider's credential) comes from you. See docs/PROVIDERS.md §2.3–2.5.
ARG INSTALL_CLIS=false
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/* \
 && if [ "$INSTALL_CLIS" = "true" ]; then npm install -g @anthropic-ai/claude-code @openai/codex; fi
RUN useradd --system --create-home helios
WORKDIR /app
COPY --from=server /src/target/release/helios /usr/local/bin/helios
COPY --from=web /src/web/dist /app/web/dist
USER helios
ENV HELIOS_HOST=0.0.0.0 HELIOS_PORT=8440 HELIOS_SPA_DIR=/app/web/dist HELIOS_LOG_FORMAT=json
EXPOSE 8440
HEALTHCHECK --interval=30s --timeout=3s CMD curl -fsS http://127.0.0.1:8440/health || exit 1
ENTRYPOINT ["helios"]
CMD ["serve"]
