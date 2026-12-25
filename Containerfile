# syntax=docker/dockerfile:1
# Turnout Hub image: `make container` (podman or docker). Rolling, no releases: the tag is `latest` plus the commit.
# No secrets are baked in: pass TURNOUT_ADMIN_PASSWORD, TURNOUT_API_TOKEN and TURNOUT_SECRET_KEY at run time.

# ---- Web UI -----------------------------------------------------------------------------------------------------
FROM docker.io/library/node:24-bookworm-slim@sha256:1e2a191da7ef812346099744c3eabe9206ad21fdde53e9c2f5d2eaa76aeb60e0 AS web
RUN npm install --global --no-audit --no-fund pnpm@11
WORKDIR /src/apps/web
COPY apps/web/package.json apps/web/pnpm-lock.yaml apps/web/pnpm-workspace.yaml ./
RUN pnpm install --frozen-lockfile
COPY apps/web ./
RUN pnpm run build

# ---- Cargo manifests only: the dependency layer below is rebuilt only when these change ---------------------------
FROM docker.io/library/debian:bookworm-slim@sha256:89752e4ca018819124905ecbc6990f385c0e2aab3b7cf7ccb104d7ad3fc5ab5b AS manifests
WORKDIR /w
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN find crates -type f ! -name Cargo.toml -delete \
 && find crates -mindepth 1 -maxdepth 1 -type d | while read -r c; do \
      mkdir -p "$c/src"; echo > "$c/src/lib.rs"; \
    done \
 && for b in hub/src daemon/src cli/src desktop/src; do echo 'fn main() {}' > "crates/$b/main.rs"; done \
 && mkdir -p crates/protocol/examples && echo 'fn main() {}' > crates/protocol/examples/export_bindings.rs \
 && find crates Cargo.toml Cargo.lock -exec touch -h -d @0 {} +

# ---- Rust -------------------------------------------------------------------------------------------------------
FROM docker.io/library/rust:1.95-bookworm@sha256:4c2fd73ef19c5ef9d54bee03b06b2839a392604fbfcd578ed948b71b37c1d7fb AS rust
RUN apt-get update && apt-get install -y --no-install-recommends sqlite3 pkg-config \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /w
ENV CARGO_TERM_COLOR=never CARGO_INCREMENTAL=0
COPY --from=manifests /w ./
# sqlx's query macros need a database with the schema: build one from the migrations (no stale `.sqlx/` cache).
COPY migrations migrations
RUN for f in migrations/hub/*.sql; do sqlite3 /schema.db < "$f"; done
ENV DATABASE_URL=sqlite:/schema.db SQLX_OFFLINE=false
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --locked --bin turnout-hub --bin turnoutd
COPY crates crates
ARG REVISION=unknown
ENV TURNOUT_COMMIT=${REVISION}
# Real sources are newer than the stub build, so cargo rebuilds the workspace crates only.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    touch crates/*/src/*.rs \
 && cargo build --release --locked --bin turnout-hub --bin turnoutd \
 && strip target/release/turnout-hub target/release/turnoutd

# ---- Runtime ----------------------------------------------------------------------------------------------------
FROM docker.io/library/debian:bookworm-slim@sha256:89752e4ca018819124905ecbc6990f385c0e2aab3b7cf7ccb104d7ad3fc5ab5b
ARG REVISION=unknown
LABEL org.opencontainers.image.title="Turnout Code Hub" \
      org.opencontainers.image.description="Control plane for coding agents: HTTP/WS API, scheduler, Git mirrors, web UI" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.licenses="UNLICENSED" \
      org.opencontainers.image.base.name="docker.io/library/debian:bookworm-slim"
# git: every Git operation of the Hub. openssh-client: origins over ssh. tini: PID 1 that forwards SIGTERM.
RUN apt-get update && apt-get install -y --no-install-recommends \
      git openssh-client ca-certificates curl tini gzip \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /var/lib/turnout --shell /usr/sbin/nologin turnout \
 && install -d -o turnout -g turnout -m 0700 /var/lib/turnout \
 && install -d /etc/turnout && touch /etc/turnout/hub.toml
# turnoutd sits next to the Hub: sandboxes download it from there.
COPY --from=rust /w/target/release/turnout-hub /w/target/release/turnoutd /usr/local/bin/
COPY --from=web /src/apps/web/dist /usr/share/turnout/web
# Options (docs/CONFIG.md): mount your own /etc/turnout/hub.toml, or pass TURNOUT_* variables (they win).
ENV TURNOUT_HUB_CONFIG=/etc/turnout/hub.toml \
    TURNOUT_HUB_HTTP_ADDR=0.0.0.0:7878 \
    TURNOUT_HUB_DATA_DIR=/var/lib/turnout \
    TURNOUT_HUB_IROH_PORT=7879 \
    TURNOUT_WEB_DIST=/usr/share/turnout/web \
    TURNOUT_NO_DOTENV=1 \
    RUST_LOG=info \
    HOME=/var/lib/turnout
USER turnout
WORKDIR /var/lib/turnout
VOLUME /var/lib/turnout
EXPOSE 7878/tcp 7879/udp
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD curl -fsS http://127.0.0.1:7878/api/v1/health || exit 1
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["turnout-hub"]
