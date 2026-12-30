# AGENTS.md — Kravn (MCP gateway + operator + client)

Operating guide for agents/developers working in this repo. Read this before adding features.

## What Kravn is
A seamless, self-configuring **MCP gateway / registry / proxy**, plus an operator console and an end-user chat client.

| Where | What |
|---|---|
| `crates/kravn-gateway` | The gateway, in Rust (axum, tokio, sqlx over SQLite and PostgreSQL) |
| [`kravn-connectors`](https://github.com/kravn-ai/kravn-core/tree/main/crates/kravn-connectors), in **kravn-core** | The built-in integrations, the plugin SDK, the guard on outgoing requests and the document reader, shared with Kravn Local and Kravn Code |
| `apps/operator`, `apps/client` | The admin console and the end-user chat, in Vue. The gateway serves the console from `apps/operator/dist` |
| `packages/{contracts,ui,plugin-sdk}` | Types and texts of the apps, their design system, and the types for people who write JavaScript plugins |
| `apps/website` | The public site, in VitePress |

Gateway comments are in Spanish. What an operator or a client reads, the docs and the commits are in English.

## Core principles (do not violate)

### 1. Tools are plugins — never hardcode a tool into app code
**Every tool/capability must be a plugin, not a built-in baked into a service.** Kravn is an MCP gateway;
the extension model is the plugin system (`hook` and `mcp-server` plugins). A
capability the platform ships itself is a **native plugin**: it lives as a seeded, pre-loaded plugin
(like **Tool Guard**) so it appears in the Plugins screen, is enable/disable-able, is composable into
virtual servers, and is reusable by any model and by external MCP clients — instead of being a
hardcoded tool special-cased inside a service.

- New capability for the chat/registry → ship it as a **native plugin**, never as a tool wired straight into `chat/`.
- An integration with an external service goes in **kravn-core**, in `crates/kravn-connectors` (its
  `docs/connectors.md` says how), so the desktop app and the editor get it too. Then update the commit that
  `crates/Cargo.toml` points to. What needs the gateway itself (the code interpreter, the approval gate) stays here, in
  `plugins/`.
- A native plugin that integrates an external service (e.g. **SharePoint** via Microsoft Graph) is just an
  `mcp-server` native plugin with a `configSchema`. Credential fields are marked `secret: true` in the schema:
  the plugin manager (`plugins/manager.rs`) encrypts them at rest (via `Encryptor`), masks them in the API/UI (write-only — blank
  preserves), and decrypts only when handing config to the plugin at runtime. A native plugin whose
  `configSchema.required` is non-empty is seeded **disabled** (it needs config first). This is the pattern for
  every credential-bearing catalog plugin.
- **Native vs remote is just a badge — every MCP server is instanceable.** A native plugin is **not** a
  singleton: it can be added **N times**, each instance a distinct `servers` row with its own
  `secret`-encrypted config in `servers.plugin_config` (a null column means "use the plugin-type default config").
  Create an instance via `POST /api/servers/plugin-instance` (`Registry::create_instance`); read/edit its config via
  `GET`/`PATCH /api/servers/:id/plugin-config`, all behind the `servers.write` console gate. Every call reads the
  configuration of its own instance, so two instances of the same plugin (two Azure subscriptions / two Outlook
  accounts, each with different credentials and access) **never cross-read** and compose into different MCP endpoints.
  Creating one validates against the **known** plugin types, not just the *enabled* ones (a credential-bearing native
  seeds disabled), and `Registry::plugins_changed` never removes a user-created instance. **Consequence for the UI:** the user sees one unified
  "MCP Servers" surface with a native/remote badge; do **not** re-introduce a separate screen or a
  "can only add once" gate for native plugins.
- Provider tool-calling (OpenAI / Anthropic / Gemini function-calling) is a **separate layer**: making a
  tool "available to a model" means wiring that provider's tool-calling, regardless of where the tool
  lives. Don't conflate "is it a plugin" (tool source) with "can this model call it" (provider wiring).
- A **hook** plugin that needs nothing from the gateway lives in `plugins/native_hooks/` (the redactor / DLP /
  prompt-injection-guard family). One that needs the database or a service (e.g. the **Human Approval Gate**) goes in
  its own file in `plugins/` and receives it when it is built. A **security-critical** hook must **fail CLOSED**: an
  error from `Hook::run` skips the hook, so answer `Verdict::Deny` when it cannot decide. Only `Unchecked` errors
  withhold the content by themselves.

### 2. Multi-tenant scoping on every per-user data path
Chat conversations, projects, documents and attachments are per-user. Every repo query and route must be
scoped by `user_id` (and conversation/project ownership). Never pair a stored secret with a
caller-supplied URL; never derive a token-redirect origin from request headers.

### 3. One SQL for SQLite and PostgreSQL, schema-aware
Repositories (`db/*.rs`) write a single SQL, with `?`, that runs on both. Schema changes go through versioned migrations
in `crates/kravn-gateway/migrations/{sqlite,postgres}`, one file per engine with the same number. **Append, never edit a
shipped one, not even a comment:** its checksum is stored in every database, and the gateway refuses to start if it
changed. Booleans are `integer` 0/1.

**Always reference tables UNQUALIFIED** (`users`, never `public.users`). The PostgreSQL schema is the operator's choice
(`KRAVN_DB_SCHEMA`) and reaches every connection through `search_path`. The gateway creates it only if it is missing: it
looks it up in `information_schema.schemata` first, because `CREATE SCHEMA IF NOT EXISTS` asks for the privilege to create
even when the schema exists, and that breaks an account that only owns its schema. On SQLite it does not apply.

MySQL and SQL Server are not supported: asking for them stops the boot with a clear error.

### 4. Config lives in the app, secrets are fail-closed
Only true infra is env (DB, secret, port, public URL, role). Everything else is runtime DB-backed
settings. Credentials are encrypted at rest and write-only (never read back to clients).

### 5. Validate + adversarially review substantial changes
Unit tests with every change, plus typecheck + build + a smoke test for new surfaces; for anything security-sensitive run an adversarial
review and fix confirmed findings before declaring done.

**Security is re-validated on EVERY change — see [`SECURITY.md`](./SECURITY.md) (mandatory).** It holds the
trust boundaries, the invariants that must never break (tokens Bearer-only & never in URLs; atomic
fail-closed single-use codes/tickets; authorize + ownership on every route; scope confinement; stdio/plugins
admin-only; secrets encrypted/write-only; security headers/CORS/`trustProxy` in-app; no leaky errors), the
inventory of controls, the accepted residual risk (top open item: **per-MCP entitlements are opt-in — mark
sensitive virtual servers `restricted`**), and the per-change checklist + review process. Before calling any
change done, run the SECURITY.md §6 checklist against your diff; if it touches auth, tokens, routes, MCP,
OAuth, SSO, plugins, DB or headers (§5), run the adversarial review and fix confirmed findings first. Add a
row to the SECURITY.md change log for any release that touches security.

Two invariants surfaced by the governance review, easy to reintroduce:
- **Tamper / pinning fingerprints are full-width hashes, never a truncated `short_hash`.** A 48-bit digest of
  attacker-controlled content (e.g. a tool description a malicious upstream fully controls) is
  second-preimage-feasible in GPU-hours, which defeats the detection. Use the full SHA-256 (`mcp/definition.rs`).
- **A per-endpoint pipeline control must be enforced on BOTH planes.** Every caller of `Registry::invoke` must say which
  MCP endpoint the call comes through, the MCP data plane (`mcp/downstream.rs`) **and** the built-in chat (`chat/`), or a
  per-endpoint overlay (the approval gate, usage metering) silently does nothing on whichever path forgets it.

### 6. Live updates via SSE, never front-end polling
When the operator (or any UI) needs to reflect server-side changes, push them over **Server-Sent Events**,
don't poll an API on a timer. The mechanism is already built: `Events` (`events.rs`). Call `events.fire(Change::Registry)`
where state changes and it reaches the connected clients through `GET /api/events` (`routes/events.rs`, authenticated,
SSE with a heartbeat). The
operator subscribes with the `useEventStream(onEvent)` composable (`lib/events.ts`) — a fetch-based reader so
the Bearer token rides the `Authorization` header (native `EventSource` can't), auto-reconnecting and
auto-unsubscribing on unmount. To add a new live signal: add it to `Change`, `fire()` it at
the mutation site, and handle it in the view's `useEventStream` callback. Do NOT introduce `setInterval`
polling of `/api/*` for freshness.

### 7. Every integration ships a brand icon AND is documented on the public site
Each catalog server and native `mcp-server` plugin shows a **brand logo** in the operator so users can
tell products apart at a glance (unified catalog cards, detail modal, installed list — reused anywhere a
tool's origin is shown, e.g. the grouped Tools/Resources/Prompts lists — and on the public website's
integrations gallery). Logos are baked (build-time devDependencies only, nothing imported at runtime; the
operator CSP blocks remote images so icons must stay inlined) into `packages/contracts/src/brand-icons.ts`
from **three** sources, in priority order: (1) **simple-icons** as a monochrome `{ path, hex }` (24×24);
(2) **Iconify** (`@iconify-json/{logos,mdi,cib}`) for brands simple-icons dropped/lacks — Microsoft/Amazon
were removed from simple-icons — baked as a full-SVG `{ body, viewBox }` (logos = full colour; mdi/cib =
monochrome tinted by `hex` via `currentColor`); and (3) **Logo.dev** as a last resort for real companies no
icon set has — fetched at build time and baked as a base64-PNG data URI `{ src }` (the operator CSP allows
`img-src data:`). All three render from one source — the operator (`IntegrationIcon.vue`) and the website
(`IntegrationsGallery.vue`) each branch on `icon.src` (`<img>`) / `icon.body` (v-html of build-baked, trusted
markup) / `icon.path`. Missing brand in **all** sources → a deterministic coloured **monogram** fallback (a
wrong/unrelated icon is worse than initials — some niche MCP servers genuinely have no brand logo anywhere).

**When you add a new integration, do ALL of the following:**
1. **Icon** — regenerate the shared map: `node apps/operator/scripts/gen-brand-icons.mjs`, then rebuild
   `@kravn/contracts` (the operator/website typecheck against its `dist`, not the source). If the logo
   doesn't match (id doesn't normalise to the simple-icons slug), add an entry to `OVERRIDE` (catalog) or
   `NATIVE`/`DERIVED` (plugin/shared-glyph). If simple-icons lacks the brand, add it to the **`ICONIFY`** map
   (id → `'set:name'`, plus a tint hex for a monochrome mdi/cib icon) — browse `logos`/`mdi`/`cib` (or the
   whole collection at icon-sets.iconify.design) for the right one; add the set as a build-time devDep if
   it's not `logos`/`mdi`/`cib`. If **no** icon set has it but it's a real company, add it to the **`LOGODEV`**
   map (id → domain; resolve the canonical domain via Logo.dev's search API) and regen **with a token**:
   `LOGODEV_TOKEN=pk_… node apps/operator/scripts/gen-brand-icons.mjs` — it bakes the PNG as a data URI and
   the `fallback=404` probe drops anything Logo.dev has no real logo for (those stay monogram). The token is
   build-time only — never commit it; the generator preserves already-baked Logo.dev logos when run without
   it. Note: Logo.dev's free tier expects attribution. Only if the brand exists in **no** source is the
   monogram fallback correct — leave it (do not force an unrelated icon).
2. **Public website** — a new integration is user-facing, so it MUST appear on the site. The integrations
   gallery (`apps/website/.vitepress/integrations.data.ts` + `theme/IntegrationsGallery.vue`, shown on the
   landing page and `/integrations`) is **generated from the shared catalog**, so:
   - **Catalog server** (`MCP_SERVER_CATALOG` entry) → it appears in the gallery automatically. Nothing else
     to write (do NOT hand-add a per-integration page).
   - **Native mcp-server plugin** → add it to `NATIVE_INTEGRATIONS` in `packages/contracts/src/server-catalog.ts`
     (so the gallery + landing list it) **and** add a row to the built-in table in `apps/website/guide/plugins.md`.
   Keep the "100+" count phrasing in `guide/what-is-kravn.md` roughly current if the catalog grows a lot.
   **Scope boundary:** the public site says *what* an integration is and *that* it exists — it is NOT where
   operational / field-level / troubleshooting detail lives (how to find a value, per-field gotchas, error
   fixes). That belongs **in the plugin config where the user actually sets it up**: the `configSchema` field
   `description`s and the manifest `setup` text (rendered as Markdown in the operator). Don't duplicate config
   help into `guide/plugins.md`.

### 8. Every user-facing string is localized (i18n)

The platform is multi-locale. The supported locales are the single source of truth in
`packages/contracts/src/i18n.ts` (`LOCALE_CODES` / `AVAILABLE_LOCALES`), keyed by **ISO `language-REGION`
code** (`en`, `es-AR`, `fr-FR`, `pt-PT`, …). Everything keys off that code so a regional variant (e.g.
`es-UY`) is added by: one row in `i18n.ts` + one message file per app. The instance default lives in
`settings.general.locale` (served publicly on `/api/bootstrap`); each user may override it for their session
(persisted in `localStorage`, key `kravn-locale`). Resolution order: **user override → instance default →
`navigator.language` → `en`**.

**Rule — any new user-facing feature MUST support all defined locales.** Concretely:

- **No hardcoded human-readable strings** in `apps/client` or `apps/operator` templates/`.ts` — buttons,
  labels, placeholders, `title`/`aria-label`, toasts, empty states, validation messages. Use `t('area.key')`
  (`vue-i18n`; `const { t } = useI18n()`), and add the key to **every** locale file under
  `apps/{client,operator}/src/i18n/locales/*.ts` — English first (the base + fallback), then a correct
  translation for `es-AR`, `fr-FR`, `pt-PT`. Never leave a key present in one locale and missing in another.
- **Keep keys in sync across all locale files.** A missing key silently falls back to English — a bug, not a
  feature. When you add/rename a key, update all locale files in the same change.
- **Interpolate, don't concatenate.** Use `t('x', { name })` with a placeholder; never build a sentence by
  string concatenation (word order differs per language).
- **Escape vue-i18n special characters in message VALUES.** `@`, `|`, `{`, `}` are message syntax — an
  unescaped `@` (e.g. an email like `user@company.com`) is read as a linked message and throws at runtime
  (`INVALID_LINKED_FORMAT`, surfaced as `SyntaxError: 10`), **white-screening the view** where the string is
  first used (messages compile lazily). Write the literal form: `@` → `{'@'}`, `|` → `{'|'}`, brace → `{'{'}`.
  The **`pnpm check:i18n`** guard (run in CI) compiles every message and fails the build on any such string.
- **Stored data defaults** (e.g. a conversation's default title) are not UI copy — don't translate the stored
  value; translate only the display fallback if one is shown.
- **Server-rendered / API strings**: the gateway's few user-facing HTML pages and any message shown verbatim
  in the UI should read from the same locale set where practical; a new SPA surface is never exempt.
- New locale files must stay `as const` and structurally identical to `en.ts`.

## Development, validation & release workflow

This is the loop every change goes through. The **durable record** of what shipped and why lives in **git
history + tags** (`git log`, `git tag`), the user-facing **CHANGELOG.md**, the **SECURITY.md change log**, and
**BUILD_PROGRESS.md** — not in any chat session. Keep those current so the project is fully reconstructable
from the repo alone.

1. **Implement** the change (code + contracts + migration if the schema changes) **with its unit tests**. The request
   bodies are described twice, in `packages/contracts/src` for the apps and in `crates/kravn-gateway/src/contracts` for the
   gateway: change both. `KRAVN_VERSION` is also in both.
2. **Check**, from `crates/`: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
   `cargo test --workspace`. With `KRAVN_TEST_POSTGRES=postgres://…` and `KRAVN_TEST_REDIS=redis://…` the tests also run
   on those (CI does it). From the root: `pnpm build`, `pnpm typecheck`, `pnpm check:i18n`. The console ships inside the
   gateway image, so a UI change needs a new image/chart bump.
3. **Runtime-validate the actual behavior**: boot the gateway against a throwaway data dir and exercise the new surface
   end-to-end, e.g. `KRAVN_DATA_DIR=<tmp> PORT=<p> pnpm dev:gateway` (`sh crates/scripts/fetch-python.sh` once before, for
   the code interpreter), then drive it with `curl` (setup → login → the new endpoints), asserting both the happy path AND
   the negative/guard cases. Never commit those scripts. What should not break again goes in `crates/kravn-gateway/tests/`,
   which boots the gateway in the same process.
4. **Security-review security-sensitive changes** (auth, tokens, routes, MCP, OAuth, SSO, SCIM, plugins, DB,
   headers) — the adversarial review from **SECURITY.md §5–§7**: fan out finder lenses → adversarially
   verify each candidate against the code (default to *refuted* unless a concrete exploit is traced; reject
   fixes that would break a legitimate machine/consumer flow) → fix only what survives. External probes stay
   read-only/non-intrusive. Fix confirmed findings before release.
5. **Version = single source**: `charts/kravn/Chart.yaml` `version` **and** `appVersion` are bumped together
   to the new `0.1.x`. That is the release version; the app reports it and the image/chart are tagged with it.
6. **Release**: commit (imperative subject + a body explaining what/why, no `Co-Authored-By` trailer), then
   `git tag v0.1.x` and push both `main` and the tag. Pushing the tag triggers the GitHub Actions release
   workflow, which builds the gateway + client images and publishes them + the Helm chart (OCI) to the owner's
   GHCR (image `:latest`, cosign-signed, SBOM). `ci.yml` runs the checks of step 2 + `helm lint` on every push/PR.
   **Testing WITHOUT a release:** don't cut a `vX.Y.Z` for every server test. `dev-image.yml` (manual dispatch
   or push to the `beta` branch) builds **unofficial** `ghcr.io/<owner>/kravn:dev-<sha>` + `kravn-client:dev-<sha>`
   images — no `:latest`, no chart publish, no release, no version bump. Deploy from a local checkout to test the
   unreleased chart + image together: `helm upgrade --install kravn ./charts/kravn --set image.tag=dev-<sha>
   [--set client.enabled=true --set client.image.tag=dev-<sha>]`. Only bump/tag a real release once a batch proves out.
7. **Update the records — [`CHANGELOG.md`](./CHANGELOG.md) is mandatory for EVERY versioned release.** Add an
   entry under a `## [0.1.x] — <date>` heading: a benefit-first, user-facing line saying *what you can now do*
   (not the internal mechanic), tagged with the marker legend (📣 announce-worthy · 🔒 security · ⚡ perf ·
   🧩 integration · 🐛 fix). This is the user-facing history and the source for release notes/announcements, so
   it is never skipped — even a fix gets a 🐛 line. Also add a **SECURITY.md** change-log row if the release
   touched security, and a **BUILD_PROGRESS.md** entry for any substantial feature.
8. **Update the public website when a change is USER-FACING.** If a release adds or changes a capability a
   user would configure or rely on (a new integration/plugin, an auth/SSO/KMS/audit capability, a config
   surface, an install/deploy step), update the marketing/docs site in [`apps/website`](./apps/website) —
   the relevant guide page, the **Installation Manual**, and/or **Get Started** — so the public docs never
   lag the product. Explain *what it is* and *how to implement it* (config/env, prerequisites, steps).
   Follow [`apps/website/SEO.md`](./apps/website/SEO.md) for any title/description/OG changes, and register
   new pages in the VitePress nav/sidebar. Purely internal changes (refactors, internal fixes) need no site
   update. When in doubt, if it earned a 📣 in the CHANGELOG, it needs a website update.
   **Architecture diagram:** if a change alters the *shape* of the platform — a new plane/layer, a
   policy-pipeline stage, how consumers or upstreams connect, the registry/endpoint model, an identity/egress
   boundary — update the diagram component [`apps/website/.vitepress/theme/ArchitectureDiagram.vue`](./apps/website/.vitepress/theme/ArchitectureDiagram.vue)
   (rendered in `guide/concepts.md`) so it stays accurate. It's theme-aware and pulls **live integration
   counts** from the shared catalog, so those self-update; the nodes/layers/labels are hand-authored and must
   be kept in sync by hand.

Only true infra is env (`DATABASE_URL`, secret key, `PORT`, `KRAVN_PUBLIC_URL`/`KRAVN_CLIENT_URL`,
`KRAVN_ROLE`, `KRAVN_DB_SCHEMA`, `KRAVN_TRUST_PROXY`, `KRAVN_METRICS_TOKEN`, `KRAVN_ALLOW_STDIO`); everything
else is runtime DB-backed settings. Never commit `data/` (the SQLite DB + `secret.key`).
