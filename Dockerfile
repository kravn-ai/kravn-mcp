# Kravn gateway image — the control-plane backend serving the operator SPA.
# (The client app is a separate deployable with its own Dockerfile.)
#
# The gateway is one static binary. The runtime is a security-patched Alpine with nothing else added: no Node.js, no
# package manager deps, no compiler.

# ── Operator SPA (-> apps/gateway/public) ─────────────────────────────────────
FROM node:22-alpine AS ui
WORKDIR /app
RUN npm install -g pnpm@9.15.0
# Manifests first for better layer caching.
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml .npmrc nx.json ./
COPY packages/contracts/package.json packages/contracts/
COPY packages/ui/package.json packages/ui/
COPY apps/operator/package.json apps/operator/
RUN pnpm install --frozen-lockfile --filter @kravn/operator...
COPY tsconfig.base.json ./
COPY packages packages
COPY apps/operator apps/operator
RUN pnpm --filter @kravn/contracts --filter @kravn/operator build

# ── Python for the code interpreter (CPython compiled to WASI, checked by SHA-256) ────────────────
FROM alpine:3.23 AS python
RUN apk add --no-cache curl unzip
COPY crates/scripts crates/scripts
COPY apps/gateway/assets/pyodide-wheels apps/gateway/assets/pyodide-wheels
RUN sh crates/scripts/fetch-python.sh /python

# ── Gateway ───────────────────────────────────────────────────────────────────
FROM rust:1.99-alpine AS gateway
# QuickJS (JavaScript plugins) and SQLite are C.
RUN apk add --no-cache build-base cmake perl linux-headers
WORKDIR /src/crates
COPY crates .
RUN cargo build --release --locked --bin kravn-gateway

# ── Runtime ───────────────────────────────────────────────────────────────────
FROM alpine:3.23 AS runtime
# The release version (git tag / chart appVersion) is injected here so the app reports it (dashboard,
# MCP serverInfo) instead of a hardcoded constant. Defaults to a dev marker for local `docker build`.
ARG VERSION=0.1.0-dev
ENV NODE_ENV=production \
    KRAVN_DATA_DIR=/data \
    KRAVN_VERSION=${VERSION} \
    PORT=8080
WORKDIR /app
# The latest security-patched OS packages. The uid is the one earlier images used: existing volumes keep working.
RUN apk upgrade --no-cache && apk add --no-cache ca-certificates \
 && addgroup -g 1000 kravn && adduser -D -H -u 1000 -G kravn kravn \
 && mkdir /data && chown kravn:kravn /data

# The panel and Python are found next to the binary.
COPY --from=ui /app/apps/gateway/public ./public
COPY --from=python /python ./python
COPY --from=gateway /src/crates/target/release/kravn-gateway ./

USER 1000
EXPOSE 8080
VOLUME ["/data"]

CMD ["/app/kravn-gateway"]
