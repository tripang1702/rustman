# Porting Plan: Bruno Features → Rustman

This document is the implementation plan for porting selected features from
[Bruno](https://github.com/usebruno/bruno) into Rustman. It is written against
Rustman 0.4.1 (the code in this repository) and is structured so each work
item can be picked up as an independent milestone.

> This is a **plan**, not a record of work done. Every "Current state" section
> cites the file and symbol that exists today, so the reader can verify the
> gap before touching code.

---

## Table of contents

1. [Guiding principles](#1-guiding-principles)
2. [Dependency map: what touches what](#2-dependency-map-what-touches-what)
3. [Milestone 0 — Foundations](#3-milestone-0--foundations)
4. [Milestone 1 — Variable scopes, dynamic values, autocomplete](#4-milestone-1--variable-scopes-dynamic-values-autocomplete)
5. [Milestone 2 — Per-request settings](#5-milestone-2--per-request-settings)
6. [Milestone 3 — Inherit auth, OAuth 2.0, AWS SigV4, Digest, NTLM, WSSE](#6-milestone-3--inherit-auth-oauth-20-aws-sigv4-digest-ntlm-wsse)
7. [Milestone 4 — Scripting: request/response API, post-response phase, loops](#7-milestone-4--scripting-requestresponse-api-post-response-phase-loops)
8. [Milestone 5 — Protocols: SSE, gRPC, GraphQL query builder](#8-milestone-5--protocols-sse-grpc-graphql-query-builder)
9. [Milestone 6 — Collection runner GUI, data-driven runs, reports](#9-milestone-6--collection-runner-gui-data-driven-runs-reports)
10. [Milestone 7 — Import/export: OpenCollection, HAR, WSDL, Insomnia, OpenAPI](#10-milestone-7--importexport-opencollection-har-wsdl-insomnia-openapi)
11. [Milestone 8 — Response examples and HTML docs](#11-milestone-8--response-examples-and-html-docs)
12. [Milestone 9 — Proxy UI and network settings](#12-milestone-9--proxy-ui-and-network-settings)
13. [Milestone 10 — Code generator](#13-milestone-10--code-generator)
14. [Milestone 11 — Secret variables, `.env`, masking](#14-milestone-11--secret-variables-env-masking)
15. [Cut-scope: AI, MCP, Apps, VS Code extension, mock servers](#15-cut-scope-ai-mcp-apps-vs-code-extension-mock-servers)
16. [Cross-cutting: persistence, golden tests, migrations](#16-cross-cutting-persistence-golden-tests-migrations)
17. [Suggested execution order and sizing](#17-suggested-execution-order-and-sizing)

---

## 1. Guiding principles

1. **Libraries first, UI last.** The workspace has a one-directional dependency
   graph (`docs/DEVELOPMENT.md`): `rustman-core` (no I/O) → `rustman-formats`,
   `rustman-http`, `rustman-script`, `rustman-store`, `rustman-git` → the app
   (`src/`) and `rustman-cli`. Every feature lands in the right crate first,
   with unit tests, then is wired into `src/` and `crates/rustman-cli`.
2. **One conversion path.** `RequestTabState::to_request()` is the single
   conversion from editor state to `model::Request` (see
   `src/state/tabs.rs:360`). New request fields go through it both ways; the
   `SavedRequest` round-trip is golden-tested (`src/golden_tests.rs`).
3. **`SavedRequest` is the on-disk shape.** Adding a field means a serde
   `#[serde(default)]`, a golden fixture update, and possibly a store column.
4. **Secrets stay out of git.** `rustman_core::secrets::strip_collection_secrets`
   blanks credentials in committed files and `vcs::keep_local_secrets` restores
   local values. Any new credential field (OAuth client secret, SigV4 secret,
   proxy password) must be added to both.
5. **No panics on user data.** Release builds use `panic = "abort"`. Parsers
   return errors; new parsers get a fuzz test next to the existing ones.
6. **Every feature has a test.** CI runs `cargo test --workspace --all-targets`
   twice (default and `--no-default-features`) plus `cargo fmt --check` and
   `cargo clippy --all-targets -- -D warnings` on the library crates.

---

## 2. Dependency map: what touches what

```
rustman-core ──► domain (Request, SavedRequest, Auth, Body, ResolvedRequest, AppEnvironment)
   │             template (substitute, resolve_url)
   │             run (Runner, SendOptions, Response, HttpTransport)
   │             script (ScriptHost, Effect, prepare, run_tests)
   │
   ├──► rustman-formats ── import/, export/, curl/, html
   ├──► rustman-http    ── client, transport, request, response, redirect, auth, websocket
   ├──► rustman-script  ── Engine (ScriptHost over rustman-engine)
   ├──► rustman-store   ── SQLite: collections, requests, groups, environments, history, session
   ├──► rustman-git     ── working tree, commits, branches, secrets strip/keep
   └──► rustman-update  ── self-update
app (src/) ──► state/ (RequestTabState, TabManager, AppSession), app/ (update loop),
               services/, ui/ (view only), jobs/
rustman-cli ──► core, formats, http, script, store
```

Files you will touch most, by concern:

| Concern | File(s) |
|---|---|
| Request model | `crates/rustman-core/src/domain/model.rs`, `domain/request.rs`, `domain/collection.rs` |
| Resolve/send | `crates/rustman-core/src/domain/resolved.rs`, `run.rs`, `crates/rustman-http/src/{transport,request,redirect,auth}.rs` |
| Variables/templating | `crates/rustman-core/src/template.rs`, `crates/rustman-core/src/script.rs` |
| Environments | `crates/rustman-core/src/domain/environment.rs`, `crates/rustman-store/src/environments.rs` |
| Store schema | `crates/rustman-store/src/schema.rs` (`MIGRATIONS`), `requests.rs`, `collections.rs` |
| Import/export | `crates/rustman-formats/src/import/{mod,registry,postman,swagger,har,insomnia,opencollection,wsdl}.rs`, `crates/rustman-formats/src/export/{mod,har,openapi,opencollection}.rs`, `curl/export.rs` |
| Tab state / conversion | `src/state/tabs.rs` (`RequestTabState`, `to_request`, `from_saved`, `TabSnapshot`) |
| Session settings | `src/state/session.rs`, `src/app/session.rs` (two functions must stay in step) |
| Update loop | `src/app/update/mod.rs` (dispatch), `update/request.rs`, `update/app_msg.rs`, `update/settings.rs` |
| Messages | `src/message.rs` (`RequestTab`, `RequestMsg`, `ResponseTab`, `SettingsMsg`, …) |
| Request pane | `src/ui/request/{tabs,params,headers,body,auth,scripts,url_bar}.rs`, `src/ui/layout/mod.rs:368` |
| CLI | `crates/rustman-cli/src/{main,args,report,source}.rs` |

---

## 3. Milestone 0 — Foundations

> **Status (Dec 2026):** §0.1 `SendOptions` extension and §0.2 URL encoding
> landed with M2 (see §5), and the variables part of §0.3/§0.4 landed with
> M1 part 1 (see §4): `AppEnvironment`/`EnvVariable` with `color` and
> `parent_id`, `Collection.variables`, `Group.variables`,
> `SavedRequest.request_vars` (all additive, skipped when empty), and the
> `environments_meta`/`collections_data`/`groups_data`/`global_variables`
> migrations. The rest of §0.4 (auth, tags, description, examples) landed
> with the milestones that use them: auth with M3, tags with the runner, and
> descriptions and response examples with M8.

Everything below builds on these shared primitives. Land them first, in one
or two PRs, so later milestones don't each invent their own.

### 0.1 `SendOptions` extension

`SendOptions` (`crates/rustman-core/src/run.rs:19`) currently holds only
`timeout` and `body_limit`. Per-request settings (M2) and redirects need more:

```rust
pub struct SendOptions {
    pub timeout: Duration,
    pub body_limit: usize,
    /// None = follow up to `max_redirects`; Some(0) = don't follow.
    pub follow_redirects: bool,
    pub max_redirects: usize,
    /// Percent-encode the URL before sending (Bruno's `encodeUrl`).
    pub encode_url: bool,
}
```

- Default: `follow_redirects = true`, `max_redirects = 10` (matches
  `redirect::MAX_REDIRECTS`), `encode_url = false`.
- `transport.rs:62` currently compares against the constant
  `redirect::MAX_REDIRECTS`; switch it to `options.max_redirects`.
- `redirect::target` is called unconditionally; gate it on
  `options.follow_redirects`.
- Encoding is applied in `request::build` before `Url` parsing (see 0.2).

### 0.2 URL encoding helper

Bruno's `encodeUrl` encodes each path segment and each query name/value, and
leaves scheme/host/port alone; `:` → `%3A`, space → `%20`, `#` → `%23`.
Add to `crates/rustman-core/src/url.rs`:

```rust
pub fn encode_url_path_and_query(url: &str) -> String;
```

Reuse `encode_query_component` for the query part; add a path-segment encoder
that keeps `/`. Unit tests for: existing `%xx` not double-encoded, `#` inside
query treated as data, IPv6 hosts untouched, userinfo untouched.

### 0.3 `AppEnvironment` gains identity/metadata

`AppEnvironment` (`crates/rustman-core/src/domain/environment.rs`) is a flat
`variables: HashMap<String, String>`. Bruno needs:

```rust
pub struct AppEnvironment {
    pub id: String,
    pub name: String,
    /// Preserved order for the UI table (HashMap iteration is random).
    pub variables: Vec<EnvVariable>,
    pub is_active: bool,
    /// Optional accent colour for the environment chip (Bruno colour coding).
    pub color: Option<String>,
    /// Bruno-style parent environment (variables merge ancestor → parent → self).
    pub parent_id: Option<String>,
}

pub struct EnvVariable {
    pub id: String,
    pub key: String,
    pub value: String,
    pub enabled: bool,
    /// Secret values never leave the local store (M11).
    pub secret: bool,
    /// "string" | "number" | "boolean" | "object" (M1 typed variables).
    pub kind: VariableKind,
    pub description: String,
}
```

This is a **breaking change** to the stored JSON blob. Migration
(`crates/rustman-store/src/environments.rs`): read the old
`JSON object {key: value}` shape into `Vec<EnvVariable>` with `kind = String`,
`enabled = true`, `secret = false`; write the new shape. Keep a round-trip
golden test and add a legacy fixture under `tests/fixtures/golden/legacy/`.
Because `AppState::environments` is `Vec<AppEnvironment>` and every call site
indexes `.variables`, either provide a `fn get(&self, name: &str) -> Option<&str>`
and `fn pairs(&self)` compatibility accessor, or update the ~call sites in
one pass (grep `\.variables` — mostly `template.rs`, `script.rs`,
`src/app/request_ops.rs`, `src/ui/request/url_bar.rs`, sidebar environments).

> Note: `HashMap` iteration order is random, so the current code cannot
> guarantee a stable variable preview order. Switching to `Vec<EnvVariable>`
> also fixes that.

### 0.4 `Request` / `SavedRequest` additive fields

To avoid a second golden churn, add the new optional fields up front with
defaults, even if some stay unused until later milestones:

- `SavedRequest`:
  - `timeout_ms: Option<u64>`
  - `follow_redirects: Option<bool>`
  - `max_redirects: Option<usize>`
  - `encode_url: Option<bool>`
  - `auth_inherit: bool` (M3; default `true` for new requests? — see 6.1)
  - `oauth2: OAuth2Settings` (M3)
  - `aws_v4: AwsV4Settings` (M3)
  - `digest: DigestSettings` (M3)
  - `ntlm: NtlmSettings` (M3)
  - `wsse: WsseSettings` (M3)
  - `request_vars: Vec<EnvVariable>` (M1)
  - `tags: Vec<String>`
  - `description: String`
  - `examples: Vec<ResponseExample>` (M8) — or a separate table, see 11.1
- `Collection`:
  - `variables: Vec<EnvVariable>`
  - `auth: Option<AuthSettings>` (collection-level auth for inheritance)
  - `scripts: Scripts`
  - `tags: Vec<String>`
  - `settings: CollectionSettings` (proxy, etc.)
- `Group`:
  - `variables: Vec<EnvVariable>`
  - `auth: Option<AuthSettings>`
  - `scripts: Scripts`
  - `tags: Vec<String>`

All serde `#[serde(default)]`. Because `SavedRequest` is stored whole as JSON
in `requests.data`, no column migration is needed for request fields; only the
store columns for collection-level or new tables need migrations.

> **Decision to make before starting:** whether to model the new auth schemes
> inside `AuthSettings` (the "keep every scheme" pattern in `model.rs`) or add
> a `Vec<AuthEntry>` (Bruno `auths[]`). Recommendation: extend `AuthSettings`
> with new `AuthKind` variants and per-scheme structs, mirroring the existing
> shape, because `effective()` already drives everything.

---

## 4. Milestone 1 — Variable scopes, dynamic values, autocomplete

> **Status (Dec 2026, parts 1 + 2 — core resolver, storage and UI, done):**
> `AppEnvironment.variables` is now `Vec<EnvVariable>` (key/value/enabled/
> secret/kind/description, plus `color`/`parent_id` on the environment),
> with `decode_variables` reading the old `{key: value}` JSON. The resolver
> lives in `rustman_core::vars` (`VariableScope`, `VariableLayer`,
> `substitute_in`, `unresolved_names`, `reaches_self`, `entries`) and is
> recursive with a depth cap (`MAX_DEPTH = 10`) and cycle detection;
> `template::substitute` and `resolve_url` are wrappers over it. Dynamic values
> are in `rustman_core::dynamic::generate`. `Request::resolve_in`/
> `SavedRequest::resolve_in` and `Runner::run_in`/`script::prepare_in`/
> `run_tests_in` take a scope; the app (`AppState::scope_for`) and CLI
> (`VariableScope::for_request`) build every layer (runtime > request >
> folder > environment chain > collection > global > process env >
> dynamic). Storage: migrations `environments_meta`, `collections_data`,
> `groups_data`, `global_variables`; `Workspace.global_variables` and
> `Change::SetGlobalVariables`; `Collection.variables`, `Group.variables`,
> `SavedRequest.request_vars`. UI (part 2): a shared variables table
> (`ui/components/vars_table.rs`) with key/value/type/secret/description,
> secret reveal, duplicate highlighting and per-row enable; Environments
> sidebar colour/parent controls; live-saving Collection/Folder/Global
> variables dialogs; a Request Vars tab; variable completion on `{{` and
> Alt+Space in the URL bar and key-value cells with name, masked value and
> scope; and URL preview expanded through the full resolver with undefined
> variable chips offering "Create in Request/Collection/Environment/Global".
> Global variables still store only key/value (no per-variable metadata).
> Typed JSON substitution stays deferred (string interpolation only).

**Bruno reference:** `variables/overview.md`, `variables/interpolation.md`,
`testing/script/dynamic-variables.md`.

### 4.1 Scope model

Precedence (highest → lowest), matching Bruno:

1. Runtime (`bru.setVar` / `set_env` during a run; Rustman:
   `set_env` today, plus a new runtime scope)
2. Request (`request_vars`)
3. Folder (`Group.variables`, walking up the parent chain)
4. Environment (active environment; ancestor → parent → self merge)
5. Collection (`Collection.variables`)
6. Global (a workspace-level store, new)
7. Process env (`{{process.env.X}}`)
8. Dynamic (`{{$guid}}`, `{{$randomEmail}}`, …)
9. Prompt (`{{?Prompt}}`) — lowest/orthogonal; can be deferred
10. OAuth2 (`{{$oauth2.<id>.access_token}}`) — depends on M3 (landed: saved tokens and fresh transport-cache tokens by `token_id`)

Implement a new resolver in `crates/rustman-core/src/template.rs`:

```rust
pub struct VariableScope {
    /// Ordered from lowest to highest precedence. Lookup walks backwards.
    pub layers: Vec<VariableLayer>,
}

pub enum VariableLayer {
    Runtime(BTreeMap<String, String>),
    Request(Vec<EnvVariable>),
    Folder(Vec<EnvVariable>),
    Environment(Vec<EnvVariable>),
    Collection(Vec<EnvVariable>),
    Global(BTreeMap<String, String>),
    ProcessEnv,           // read std::env at lookup time
}
```

Then:

```rust
pub fn substitute_in(text: &str, scope: &VariableScope) -> String;
pub fn resolve_url_in(raw_url: &str, scope: &VariableScope) -> String;
```

Keep `substitute(text, env: Option<&AppEnvironment>)` as a thin wrapper that
builds a scope with only the environment layer, so existing call sites and
tests compile unchanged. `ResolvedRequest` resolving in `resolved.rs` then
takes a `&VariableScope` instead of `Option<&AppEnvironment>`
(`Request::resolve`, `SavedRequest::resolve`). Update both the app's
`request_ops::send_request` and `rustman-cli`'s runner to build the full
scope.

**Resolver behaviour:**
- Placeholder syntax stays `{{name}}`, whitespace inside braces ignored, no
  braces in a name (see existing `next_placeholder`).
- **Recursive with cycle detection**: resolve a placeholder's value, then
  resolve placeholders inside that value, up to a depth cap (e.g. 10). A cycle
  leaves the last unresolved placeholder literal. This replaces the current
  single pass.
- **Known scopes only**: unknown names stay literal (existing rule) — Bruno's
  tooltip shows undefined names, so the UI needs the list of unknown names
  too. Add `pub fn unresolved_names(text: &str, scope: &VariableScope) -> Vec<String>`.
- **Typed values**: when a whole body token is `{{var}}` and the var is a
  number/boolean/object/array, Bruno substitutes the JSON literal (no quotes).
  Rustman interpolates strings into the body text today. For a first pass keep
  string interpolation; typed JSON-value substitution is a follow-up because it
  changes body serialization semantics. Document the divergence.

### 4.2 Dynamic variables

New module `crates/rustman-core/src/dynamic.rs`:

```rust
pub fn generate(name: &str) -> Option<String>;  // None if unknown
```

Start with the high-value subset and grow the table:

| Name | Source |
|---|---|
| `$guid`, `$randomUUID` | `uuid::Uuid::new_v4()` |
| `$timestamp` | seconds since epoch (`crate::time`) |
| `$isoTimestamp` | RFC3339 now (`chrono` is already an app dep; add to core or format by hand) |
| `$randomInt` | 0..=1000 |
| `$randomBoolean` | `true`/`false` |
| `$randomAlphaNumeric` | 1 char |
| `$randomEmail`, `$randomFirstName`, `$randomLastName`, `$randomFullName`, `$randomPhoneNumber`, `$randomCity`, `$randomCountry`, `$randomUrl`, `$randomDomainName`, `$randomUserName`, `$randomPassword`, `$randomColor`, `$randomHexColor`, `$randomIP`, `$randomIPV4`, `$randomIPV6`, `$randomMACAddress`, `$randomUserAgent`, `$randomSemver`, `$randomWord`, `$randomWords`, `$randomSentence` | small embedded word lists; no `faker` dependency needed |
| `$randomAvatarImage`, `$randomImageUrl`, `$randomDataUri` | deterministic placeholder URLs / data URI |

Resolution hook: in `substitute_in`, when a placeholder name starts with `$`,
call `dynamic::generate(name)`; on `None` treat as unknown.

Add `interpolate(text)` as a script built-in (M4) once the engine supports
calling back into host functions, or expose it via the `ScriptInput` env map
(see 7.3).

### 4.3 Storage for global and collection/folder/request vars

- **Global scope**: add a `global_variables` row (or a `settings` table) in
  `rustman-store`; expose via `AppState` and the session-free store. This is
  *workspace-wide*, not per-collection.
- **Collection vars**: `Collection.variables` (in the `collections` table as
  JSON column, or stored in the collection blob). Today the `collections` table
  only has `id, name, created_at, source`; add a `variables TEXT` column via a
  new migration in `schema.rs`.
- **Folder vars**: `Group.variables` (new `data` JSON column on `groups`, or
  add columns). `groups` currently has positional columns; add a `data TEXT`
  column for extensibility rather than a column per field.
- **Request vars**: `SavedRequest.request_vars` (inside the `requests.data`
  JSON blob — no schema change).
- **Environment parent + colour**: add `parent_id TEXT` and `color TEXT` to the
  `environments` table.

Migrations to add to `MIGRATIONS` in `schema.rs` (in order, after
`collection_source`):
1. `environments_meta` — `parent_id`, `color`
2. `collections_data` — `variables TEXT`
3. `groups_data` — `data TEXT`
4. `global_variables` — new table `global_variables (key TEXT PRIMARY KEY, value TEXT NOT NULL)`

Update `crates/rustman-store/src/{collections,groups,environments}.rs` read/write
functions and add store integration tests in `crates/rustman-store/tests/`.

### 4.4 UI

- **Variables editor** (`src/ui/sidebar/environments/mod.rs`): switch from
  `HashMap` to `Vec<EnvVariable>` rows with columns Key / Value / Type / Secret
  / Description. Add environment colour swatch and "parent environment" picker
  in the environment edit dialog.
- **Collection / Folder / Request Vars tabs**: collection settings dialog (new),
  folder context menu → "Variables", request gets a new `RequestTab::Vars`
  (currently `RequestTab` enum in `src/message.rs:305` has Params, Headers,
  Body, Auth, Scripts, Settings, WebSocket; add `Vars`). The request pane
  router is `src/ui/layout/mod.rs:368`.
- **Variable autocomplete**: a popup inside `url_bar.rs` and the key-value
  cells. Trigger on `{`/`{{` and `Alt+Space`. Needs a `MenuId` variant or a
  dedicated overlay. Show name, resolved value (mask secrets), and scope icon.
  This is UI-heavy; consider splitting into its own PR after the resolver is
  done.
- **Undefined-variable tooltip**: highlight `{{name}}` not found by
  `unresolved_names`; tooltip offers "Create in Request/Collection/Environment/
  Global" (writes to the chosen scope).
- **URL bar preview** (`expanded_url` in `url_bar.rs`): must use the new
  resolver so the preview matches the wire (the invariant in
  `docs/DEVELOPMENT.md` "Env var expansion preview").

### 4.5 CLI

- `rustman-cli`: add `--global-env` handling if global vars exist, and accept
  the new environment file shape. `--var` already overrides on top; build the
  `VariableScope` from env + `--var` + collection/folder/request vars loaded
  from the collection source.

### 4.6 Tests

- Unit: recursive resolution, cycle handling, precedence across all layers,
  dynamic values shape, `unresolved_names`.
- Property/fuzz: extend `crates/rustman-core/tests/fuzz_template.rs` to assert
  `substitute_in` never panics and always terminates (depth cap) on random
  nesting.
- Golden: new `AppEnvironment` JSON; legacy environment fixtures still load.
- App: `request_ops` test that a collection variable resolves on the wire and
  that environment parent merge works.

**Sizing:** large. ~2 PRs (core resolver + storage; UI/autocomplete).

---

## 5. Milestone 2 — Per-request settings

**Bruno reference:** `send-requests/REST/request-settings.md`.

### 5.1 Current state

- `RequestTab::Settings` exists in `src/message.rs:305` but has **no UI** and
  `src/ui/layout/mod.rs:371` maps `RequestTab::Settings` to
  `request::params::view`. The variant is effectively a placeholder.
- Timeout is global: `AppState::default_timeout_ms` (`src/app/mod.rs:167`),
  parsed in `update/settings.rs`, applied in `request_ops::send_options`
  (`src/app/request_ops.rs:114`).
- Redirect limit is the constant `redirect::MAX_REDIRECTS = 10`
  (`crates/rustman-http/src/redirect.rs:14`); redirects are always followed.
- There is no URL-encoding toggle.

### 5.2 Domain

Add to `SavedRequest` (already planned in 0.4):

```rust
pub timeout_ms: Option<u64>,
pub follow_redirects: Option<bool>,
pub max_redirects: Option<usize>,
pub encode_url: Option<bool>,
```

`None` means "use the global/default". `model::Request` gets the same optional
fields so `RequestTabState::to_request` can carry them. `From<SavedRequest>` /
`From<Request>` and `SavedRequestRef` (the borrowed serializer in
`model.rs:495`) must include them.

### 5.3 Resolution into `SendOptions`

Effective settings for a send:

```
timeout        = request.timeout_ms ?? state.default_timeout_ms (min 1s)
follow         = request.follow_redirects ?? true
max_redirects  = request.max_redirects ?? 10
encode_url     = request.encode_url ?? false
```

Put this in one pure function, e.g.
`rustman_core::run::SendOptions::for_request(global_timeout, request)` so the
app and CLI agree. `request_ops::send_options` and `rustman-cli`'s
`Runner::new` both call it.

### 5.4 HTTP layer

- `transport.rs::exchange`: read `options.follow_redirects` and
  `options.max_redirects`; replace the const check. When
  `follow_redirects == false`, return the 3xx response as-is (with its
  `Location` header and a redirect record is empty).
- `request.rs::build`: when `options.encode_url`, run
  `encode_url_path_and_query` on the final `full_url()` before building the
  `reqwest::Url`. Careful: the query is currently built from typed params
  already percent-encoded by `encode_query_component`; the `encode_url` toggle
  in Bruno is about the *raw typed URL*. Since Rustman owns params separately,
  encode only the base URL's path (and query if the URL carries an unparsed
  one) so it doesn't double-encode params. Document this nuance.
- `SendOptions` is `Copy` today; the new fields are `Copy` too, so no
  signature churn.

### 5.5 UI

- New `src/ui/request/settings.rs` rendered when
  `tab.active_request_tab == RequestTab::Settings`; wire it in
  `ui/layout/mod.rs:368` (replace the `Params` fallthrough for `Settings`).
- Add `Settings` to the request tab bar `TABS` array in
  `src/ui/request/tabs.rs:18` (currently 5 tabs; `RequestTab::Settings` is not
  listed).
- Fields: timeout (ms, 1000–300000), follow redirects toggle, max redirects
  number, URL encoding toggle. Each edits `RequestTabState` and calls the
  existing `RequestMsg::…` pattern; add messages to `src/message.rs` and a
  handler in `src/app/update/request.rs`.
- Add the fields to `RequestTabState` (`src/state/tabs.rs:124`), its
  `from_parts`, `from_saved`, `to_request`, `EditSnapshot` (undo), and the
  `TabSnapshot` session round-trip. `TabSnapshot::from` in `src/state/tabs.rs`
  lists fields by hand — the known rough edge in `DEVELOPMENT.md`.

### 5.6 Tests

- Wire test in `crates/rustman-http/tests/wire.rs`: a 302 is not followed when
  disabled; `max_redirects = 1` fails on a two-hop chain; `encode_url` turns a
  `:` in the path into `%3A`.
- Unit test for `SendOptions::for_request` precedence.
- App test: set a per-request timeout and assert `Runner` receives it.

**Sizing:** small–medium. Good first milestone; low blast radius.

**Status: done (Dec 2026).** Shipped as `SavedRequest`/`Request` optional
fields (`timeout_ms`, `follow_redirects`, `max_redirects`, `encode_url`,
skipped from serde when `None` so old files and goldens are unchanged),
`rustman_core::run::request_options` (replaces the planned
`SendOptions::for_request` and applies on top of any base `SendOptions`),
`rustman_core::url::encode_url` (re-encodes `%` too, matching typed text),
HTTP transport redirect/encode wiring, the `RequestTab::Settings` UI, and
`Runner::run` applying per-request options for the CLI. `request_options`'s
timeout takes the request's value or falls back to the base; the app's
`request_timeout()` already clamps under 1 s.

---

## 6. Milestone 3 — Inherit auth, OAuth 2.0, AWS SigV4, Digest, NTLM, WSSE

> **Status (Dec 2026):** §6.1 (Inherit auth through folders and the collection),
> the WSSE part of §6.2, M3(b) AWS SigV4 + OAuth 2.0 Client
> Credentials/Password, M3(c) Digest/NTLM, and M3(d) OAuth 2.0 Authorization
> Code landed, split into branches as planned.
> `AuthKind`/`AuthType::Inherit`, `Wsse`, `OAuth2`, `AwsV4`, `Digest` and
> `Ntlm` exist;
> `Collection` and `Group` carry auth; `resolve_auth`/`resolve_auth_settings`
> walk request → nearest folder → collection, with the Auth tab naming the
> source and folder dialogs editing folder auth. WSSE sends a fresh `X-WSSE`
> header per send. AWS SigV4 signs the final method, URL, headers and body
> hash after the body is built (`rustman-http/src/aws_v4.rs`), defaulting to
> `us-east-1`/`execute-api`; tests pin the clock through
> `ReqwestTransport::with_signing_time`. OAuth 2.0 Client Credentials and
> Password grants POST the token endpoint, cache tokens in memory per transport
> (shared by the app and CLI run), support header or query placement,
> `auto_fetch`/`auto_refresh`, manual Get Access Token/Clear Cache in the
> request, collection and folder forms, and extra token params. Credentials
> and cached tokens are stripped from git and shared exports. The request
> model carries `token_id` for `{{$oauth2.<id>.access_token}}`, which resolves
> tokens saved on OAuth 2.0 auth configs in the workspace/collection and fresh
> tokens from the transport's shared `TokenCache` (cached tokens win). Digest
> answers a 401 `WWW-Authenticate: Digest` challenge (MD5/MD5-sess/SHA-256/SHA-256-sess,
> qop `auth` or `auth-int` when the body can be resent) and retries once. NTLM
> runs the NTLMv2 Type 1 → Type 2 → Type 3 handshake over the same connection,
> returns the final 401 when Type 3 is rejected, and reports streamed/multipart
> bodies that can't be resent as errors. Authorization Code runs app-level:
> Get Access Token opens the system browser, listens for the callback on the
> configured `http://localhost` Redirect URI (or a free `127.0.0.1` port when
> blank), checks `state`, exchanges the code at the token endpoint and caches
> it like the other grants (refresh token included); the CLI has no browser
> listener and uses saved or cached tokens.

**Bruno reference:** `auth/overview.md`, `auth/oauth2-2.0/*.md`,
`auth/aws-signature.md`, `auth/digest.md`, `auth/ntlm.md`, `auth/wsse.md`.

### 6.1 Inherit auth

**Current state:** `AuthSettings` (`model.rs:119`) holds one field set per
scheme and an `active: AuthKind`. There is no collection/folder auth; each
request is self-contained. `SavedRequest` has flat `auth_type`, `basic_*`,
`bearer_token`, … fields.

**Design:**

- Add `auth: Option<AuthSettings>` to `Collection` and `Group` (0.4).
- Add a new `AuthKind::Inherit` to the enum (`domain/model.rs:107`) and
  `AuthType::Inherit` (`domain/request.rs:78`). **Keep `AuthType::from_str`
  defaulting unknown strings to `None`** so old files load; add `"inherit"`
  explicitly.
- New function in `rustman-core` (pure):
  ```rust
  pub fn resolve_auth<'a>(
      request: &'a AuthSettings,
      folder_chain: &[&'a AuthSettings],   // nearest folder first
      collection: Option<&'a AuthSettings>,
  ) -> (Auth<&'a str>, AuthSource);
  ```
  Walk request → folders → collection; the first non-Inherit wins. `AuthSource`
  tells the UI where it came from ("Collection: Basic Auth"), matching Bruno's
  banner.
- Resolution happens in `resolved.rs::Sendable::resolve`: today it calls
  `self.auth.map(sub)`; replace with the inherit-aware lookup built from the
  scope/location the request belongs to. `Request::resolve` /
  `SavedRequest::resolve` signatures need the folder chain and collection
  passed in (a small `RequestContext` struct is cleaner than 3 params).
- The app's `request_ops::send_request` already has `state.groups` and
  `state.collections`; build the context there. CLI builds it from the loaded
  `ImportedCollection` tree.
- UI (`src/ui/request/auth.rs`): add "Inherit" to the auth picker; when
  selected, render the effective auth read-only with the source banner and a
  link to open that collection/folder (a new dialog or the collection settings
  page).

### 6.2 New auth kinds

Extend `AuthKind` / `AuthType` and `AuthSettings`. Each new scheme is a
struct on `AuthSettings` plus a field on `SavedRequest`:

```rust
pub struct OAuth2Settings {
    pub grant: OAuth2Grant,           // AuthorizationCode | ClientCredentials | Password
    pub authorization_url: String,
    pub access_token_url: String,
    pub refresh_token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
    pub username: String,
    pub password: String,
    pub redirect_uri: String,
    pub token_id: String,             // for {{$oauth2.<id>.access_token}}
    pub add_token_to: TokenPlacement, // Header { prefix } | Url { param }
    pub auto_fetch: bool,
    pub auto_refresh: bool,
    /// Cached token (access/refresh/expiry). Not in git (secret).
    pub token: OAuth2Token,
    pub extra_params: Vec<KeyValue>,  // additional body/query/header params
}

pub struct AwsV4Settings {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    pub region: String,
    pub service: String,
    pub profile_name: String,
}

pub struct DigestSettings { pub username: String, pub password: String }
pub struct NtlmSettings  { pub username: String, pub password: String, pub domain: String }
pub struct WsseSettings  { pub username: String, pub password: String }
```

`Auth<S>` gains variants, `Auth::header()` returns what it can (Bearer/Basic/
API key/Cookie today; SigV4/Digest/WS* cannot be a single static header —
see 6.3), and `AuthSettings::effective` includes the new kinds.

**Important:** `Auth::header()` is assumed to be a pure function of the
config. AWS SigV4 and Digest depend on the *request* (method, URL, headers,
body hash) and Digest/NTLM need a challenge-response round trip. So:

- Move scheme application out of `auth.rs::auth_header` into a small trait or
  match in `rustman-http`, invoked from `transport.rs::exchange` where the
  `reqwest::RequestBuilder` exists:
  ```rust
  // crates/rustman-http/src/auth.rs
  pub(crate) fn apply_auth(builder: RequestBuilder, auth: &Auth<String>, body: &[u8])
      -> RequestBuilder
  ```
- **AWS SigV4** is computable ahead of time from the canonical request:
  method, encoded path/query, signed headers, `x-amz-date`, SHA-256 of the
  body. Implement in `rustman-http/src/aws_v4.rs` (no new crate; use `hmac`,
  `sha2` already in the workspace). Needs the final body bytes — compute after
  `request::build` materialises the body.
- **Digest / NTLM** need a 401 challenge: send once, parse
  `WWW-Authenticate`, compute the hash/response, resend. This complicates
  `exchange` (currently one request + redirect loop). Add an auth retry step
  before the redirect loop. **NTLM and Digest are the most complex**; recommend
  landing them last in this milestone or deferring.
- **WSSE** is a static `X-WSSE`/`Authorization: WSSE` header from username,
  password and a nonce (a timestamp + Base64 SHA-256 digest) — a pure function,
  fits `Auth::header`.
- **OAuth 2.0** token fetch is a network call *before* the main request. Put it
  in `rustman-http` as a `TokenStore` (in-memory + persisted via the store)
  with `fetch_token(&client, &OAuth2Settings)` and `refresh(...)`. The app
  triggers fetch on send when `auto_fetch` and the token is expired; the token
  is injected by `apply_auth` as `Authorization: Bearer …` or the configured
  query param. Authorization Code needs a browser redirect flow — open the
  system browser (`open` crate is already an app dep) and listen on a local
  port for the callback; this is app-level, not CLI-friendly. For a first
  pass, support **Client Credentials** and **Password** (pure HTTP POST token
  requests), and leave Authorization Code for a follow-up PR.
- Token cache is a secret: add `OAuth2Token` fields to
  `strip_collection_secrets` / `keep_local_secrets` and exclude from exports.

### 6.3 Secret handling

Update `crates/rustman-core/src/secrets.rs`:
- `strip_collection_secrets`: blank `oauth2.client_secret`, `oauth2.token.*`,
  `oauth2.password`, `aws_v4.secret_access_key`, `aws_v4.session_token`,
  `digest.password`, `ntlm.password`, `wsse.password`, collection/folder auth
  copies. (The existing function blanks bearer/basic/api key/jwt/cookie/header
  rows; extend it.)
- `keep_local_secrets`: restore the same.
- Also extend Postman export's secret omission and the `ExportOptions`
  behavior.

### 6.4 UI

`src/ui/request/auth.rs` add auth-type entries (Inherit, OAuth 2.0, AWS Sig V4,
Digest, NTLM, WSSE) and their field forms. OAuth2 needs a "Get Access Token"
button (calls the fetch task), "Clear Cache", token placement controls, and
extra-params table. Collection/folder auth gets the same form inside the
collection/folder settings dialog.

### 6.5 Tests

- `auth.rs` unit tests per scheme header (WSSE, static parts of SigV4).
- Wire test with a local server: SigV4 signature header present and
  deterministic (fixed clock via a test hook); Digest 401 → retry; OAuth2
  client-credentials token POST then bearer on the resource (a tiny test
  server serving both endpoints).
- Golden: `SavedRequest` with each new auth field.
- Secrets: strip/keep round trip for new fields.

**Sizing:** large. Split into: (a) Inherit + WSSE, (b) AWS SigV4 + OAuth2
client credentials/password, (c) Digest/NTLM, (d) OAuth2 auth code.

---

## 7. Milestone 4 — Scripting: request/response API, post-response phase, loops

> **Status (Dec 2026, engine v0.4.0, M4 complete):**
> `rustman-engine` v0.2.0 adds `while`/`for` loops, `fn`/`return` functions,
> `break`/`continue`, `else if`, `* / %` and unary `-`, indexing,
> `len`/`keys`/`values`, `regex_match`/`regex_replace`, request reads
> (`method`, `request_name`, `tags`), `set_url`, `set_method`,
> `delete_header`, `interpolate`, the extra response fields (`status_text`,
> `headers`, `duration_ms`, `url`, `size_bytes`) and bounded limits (10,000
> loop iterations/calls/effects, call depth 64, 32 MiB of effect text). The
> host maps the new inputs/effects in `rustman-script` (`run_with` +
> `HostHooks`), and `interpolate` resolves named and dynamic `{{$...}}`
> values through `rustman_core::vars::substitute_in`. Request-level
> `post_response_script` is persisted additively (skipped when empty),
> editable in the request Scripts tab and collection settings, mapped through
> OpenCollection `after-response`, and run between the collection's
> post-response script and the test scripts.
>
> `rustman-engine` v0.3.0 adds runtime and collection variable effects
> (`set_var`, `set_collection_var`), runner control (`set_next_request`,
> `skip_request`, `stop_execution`) and `iteration_data()`. Scripts now run
> folder chains (`Group.scripts` persisted additively with
> `Change::SetGroupScripts` and edited in folder settings) under a collection
> `script_flow` (`sandwich` default or `sequential`, persisted additively and
> imported/exported via OpenCollection `extensions.bruno.scripts.flow`). The
> app saves collection-variable writes, the runner honors skip/jump/stop and
> carries runtime/collection writes by iteration, reports gain an optional
> `skip_reason` (`SSE`/`script`), and OpenCollection imports/exports folder
> scripts. `docs/scripting.html`, its LLM prompt, the README and
> `DEVELOPMENT.md` are updated.
>
> `rustman-engine` v0.4.0 adds standalone lowercase-hex hash built-ins
> (`md5`, `sha1`, `sha256`, `sha512`) and HMAC built-ins (`hmac_md5`,
> `hmac_sha1`, `hmac_sha256`, `hmac_sha512`, text first and key second like
> `aes_encrypt`), with the built-in table, LLM prompt and worked example in
> `docs/scripting.html`. M4 is complete.

**Bruno reference:** `testing/script/javascript-reference.md`,
`script-flow.md`, `inbuilt-libraries.md`, `dynamic-variables.md`.

This is the **biggest semantic gap**: Rustman's engine (`rustman-engine`, a
separate pinned repo) is a small language with no loops, functions or regex,
and only `env`/`header`/`header()`/`cookie`/`body`/`url`/`test`/`print`/
`contains`/base64/`jwt_decode`/`json_parse`/`json_stringify`/AES built-ins.

Porting JavaScript (Bruno uses Node + Chai) is out of scope and against
Rustman's "no JS runtime" principle. The realistic port is **raising the Rust
engine's power to match the common Bruno scripts**. Track as sub-items:

### 7.1 Engine additions (`rustman-engine` repo, tag bump)

- `while`/`for` loops (bounded iteration count to keep the termination
  guarantee and `panic = "abort"` safety).
- User-defined functions (`fn name(args) { … }`).
- Regex: `regex_match`/`regex_replace` built-ins backed by a pure-Rust crate
  if the engine accepts dependencies; otherwise a small matcher. (The app uses
  `fancy-regex` via the editor fork; check the engine crate's dep policy
  first.)
- Arithmetic: `*`, `/`, `%`, unary minus.
- `else if`.
- List/object helpers: `len`, `keys`, `values`, indexing, `map`/`filter` if
  functions land.

Each addition: a commit in `rustman-engine`, a tag, a `Cargo.toml` tag bump
here (`rustman-engine = { git = …, tag = "vX" }`), and update
`docs/scripting.html` (the built-ins table, syntax section, and the LLM
prompt block in the "Prompt for an LLM" section).

### 7.2 `ScriptInput` and `Effect` extension

`crates/rustman-core/src/script.rs`:

- `ScriptResponse` grows: `status_text`, `headers`, `duration_ms`, `url`,
  `size_bytes` so scripts can test headers/time/size.
- `Effect` grows: `SetUrl(String)`, `SetMethod(String)`, `DeleteHeader(String)`,
  `SetRuntimeVar { name, value }`, `SetCollectionVar`, `SetNextRequest`,
  `SkipRequest`, `StopExecution`.
- `ScriptInput` gains: `request` metadata (method, name, tags), `runtime` vars,
  `collection` vars, `folder` vars, iteration data.
- Add a **`post_response` script phase** separate from `test` (Bruno runs
  Request Post Script before Test Script). This means `Scripts` grows
  `post_response: String` and `SavedRequest` gets `post_response_script`, plus
  a `ScriptSource::PostResponse` variant and a request-pane tab. `run_tests`
  becomes `run_after_response` running post then test. The UIs
  (`src/ui/request/scripts.rs`) get a third editor and the Tests tab keeps
  showing tests.
- **Script flow** (sandwich/sequential) with collection/folder/request levels:
  add `scripts: Scripts` to `Collection` and `Group` (0.4) and a
  `CollectionSettings.script_flow`. `prepare`/`run_tests` iterate the chain
  collection → folder → request in the chosen order. (Landed: folder scripts
  are on `Group.scripts` and edited in folder settings; collection scripts
  live in `CollectionSettings` next to `script_flow`, with `prepare_chain` and
  `run_response_chain` building the chain.)

### 7.3 `interpolate` and dynamic variables in scripts

Bruno's `bru.interpolate("{{$randomEmail}}")`. In Rustman, expose dynamic
values and variable lookup to scripts as built-ins:
`interpolate(text)` resolving against the active `VariableScope` (passed into
the engine via `ScriptInput` as a serialized map, or as a host callback if the
engine supports effects). Simplest: precompute nothing; add `Effect::Interpolate`
that the host resolves after the script returns — but the script needs the
result *during* execution. So the engine needs a host-call hook. This is a
larger engine change; sequence it after 7.1.

### 7.4 `bru.runner`-style control

`set_next_request`, `skip_request`, `stop_execution` affect the collection
runner (M6). Add them to the engine as effects and have `rustman-cli` / the
runner loop honour them (jump/stop/skip). `iteration_data` comes from the row
being run. (Landed in engine v0.3.0 and the shared runner; single sends ignore
the skip/next/stop effects.)

### 7.5 What we are *not* porting

- The JavaScript sandbox, npm libraries, `require`, external JS files.
- Chai `expect` — Rustman's `test(name, cond)` is the equivalent. Document the
  mapping in `docs/scripting.html` ("Migrating from Bruno scripts").

**Sizing:** large and spread across two repos. Highest-value subset: 7.1
(loops/functions/arithmetic), 7.2 (response fields + `SetUrl`/`SetMethod`/
`DeleteHeader` + post-response phase), 7.4 (runner control).

---

## 8. Milestone 5 — Protocols: SSE, gRPC, GraphQL query builder

### 8.1 SSE

**Bruno reference:** `send-requests/REST/sse.md`.

- Trigger: request has `Accept: text/event-stream` (or response
  `Content-Type: text/event-stream`).
- `rustman-http`: add `sse.rs` that, instead of `response::read`, keeps the
  response stream open and forwards `data:`/`event:`/`id:` events over an
  `mpsc` channel, like `websocket.rs` does. `http` (`reqwest`) is built with
  `stream` (already a feature).
- App: a `sse` tab mode (similar to `WsState` in `src/state/tabs.rs:15`): the
  Response Body tab appends incoming events live; Send becomes Cancel; the
  subscription in `src/app/subscription.rs` listens to the event stream (mirror
  the WebSocket subscription).
- CLI/runner: skip SSE requests during collection runs (Bruno does the same).

**Status: done (Dec 2026).** `Headers::is_event_stream` /
`accepts_event_stream` in `rustman-core` detect response `Content-Type` and
explicit request `Accept` (ignoring parameters/case, excluding `q=0` and
wildcards). `ReqwestTransport::open` returns an open `SseStream` for event
stream responses; `SseParser` handles incremental UTF-8/chunked `data`,
`event` and `id` fields (CR/LF/CRLF, BOM, comments), and `sse::stream`
forwards parsed events over `mpsc` until EOF, read error, or receiver drop.
The timeout covers the handshake and redirects but does not cut off the open
stream; `HttpTransport::send` refuses event streams instead of hanging. The
app renders the headers immediately, keeps Send as Cancel/Esc while the
stream is active, appends events live to Response Body and the paged viewer
(search included), shows read errors inline, and stops on EOF/error/abort;
SSE state is transient and ignored by session snapshots. Collection runs
skip requests whose effective headers (including collection headers) accept
`text/event-stream` before sending (pre-request scripts still run so they
can shape `Accept`), reporting them as skipped rather than failed. Test
scripts do not run for skipped requests.

### 8.2 gRPC

**Bruno reference:** `send-requests/grpc/*.md`.

- New crate `crates/rustman-grpc` (depends on `core`): tonic/prost or
  `grpcio`? Prefer pure-Rust `tonic` + `prost` + `prost-reflect` for server
  reflection. This adds a sizeable dependency; confirm the workspace accepts
  it (it conflicts with nothing in the current graph, but the release profile
  is size-sensitive — `opt-level = 3`, `lto`).
- New `RequestKind` on the request model (`Http` | `Grpc` | …), or a
  protocol field on `SavedRequest`. `SavedRequest` grows `grpc: GrpcSettings`
  (method path, proto file content/path, reflection toggle, message body,
  metadata `Vec<KeyValue>`, streaming mode).
- Proto file parsing and reflection: `prost-reflect` can load a `.proto` file
  or reflect from the server. Message editor: JSON representation of the proto
  message (Bruno uses JSON-ish), then encode to protobuf.
- Streaming: unary, server, client, bidi over the same stream pattern as SSE/
  WebSocket.
- UI: a gRPC request pane with method dropdown (from proto/reflection),
  Metadata tab, Message body, response stream.
- This is a **large** milestone; consider it standalone and optional.

### 8.3 GraphQL query builder + schema explorer

- Rustman already sends GraphQL (query + variables, `graphql_body` in
  `domain/request.rs:289`). What's missing: **introspection** and a schema
  explorer UI, plus `operationName` and editor autocomplete.
- Add an "introspect" action that POSTs a fixed introspection query to the
  URL and parses the schema into a tree (`graphql-parser` or plain JSON walk).
- `graphql_body` should accept `operationName` (optional field in
  `graphql_variables` or a new `graphql_operation` string).
- UI: a side panel listing Query/Mutation fields with checkboxes that builds
  the query (Bruno's query builder). Medium-large UI work.

**Status: done (Dec 2026).** `rustman_core::graphql` holds the fixed
introspection query (`INTROSPECTION_QUERY`, limited to fields from the 2018
spec so older servers still answer), the introspection response parser with
clear HTTP/GraphQL error messages, the query-builder selection tree and
document builder (`toggle_root_selection` checks ancestors, `build_query`
falls back to `__typename` and caps recursion depth), and schema-aware field
completion (`field_completions`, `apply_completion`). `graphql_operation` is
an additive persisted field on `SavedRequest`, snapshots and tabs (omitted
when blank, so old files and goldens stay unchanged); `graphql_body` emits
`operationName` only for a non-blank name, and the HTTP transport, cURL
export, code generators, HAR and OpenAPI export all carry it. The app's
GraphQL body pane has the operation-name field, **Introspect**/**Refresh**
against the request's URL with its headers, auth, collection settings,
variables and proxy (generation-guarded with cancel on restart), a
Query/Mutation schema explorer with checkboxes, expandable types and
**Insert**/**Replace** builder actions, and a schema-aware completion popup
opened by typing or Ctrl+Space/Alt+Space and driven with arrows, Tab/Enter and
Escape. Schema, selections, expansion and completion are transient tab state
and never persisted.

**Sizing:** SSE small; GraphQL builder medium; gRPC large.

---

## 9. Milestone 6 — Collection runner GUI, data-driven runs, reports

**Bruno reference:** `testing/automate-test/*.md`, `bru-cli/run/*.md`.

**Status (Dec 2026, mostly done).** The shared runner is in
`rustman_core::runner` (`run_collection`, `RunPlan`, `RunControl`), used by
both `rustman-cli run` and the app. It supports iterations, CSV/JSON data rows
as per-iteration variables (CLI runtime `--var` still wins), parallel
iterations with bounded concurrency and a cloned environment per iteration,
tag filtering over inherited collection/folder/request tags, pause/resume/stop
with cancellation, and JSON, JUnit and self-contained HTML reports
(`report_*` helpers). CLI flags are added for all of these; tag editing lives
in request Settings, collection Settings → Presets, and the folder settings
dialog, with tags persisted additively on requests, collections and folders.
The app has the collection runner dialog (top-bar icon and collection menu):
request checklist, environment, iterations, data file, tags, parallel
concurrency, live results, per-iteration request/response detail, save report,
and environment and collection-variable changes applied and persisted when a
run finishes; closing the window cancels an active run. Scripts control runs
through `set_next_request`, `skip_request` and `stop_execution`, read the
current data row with `iteration_data()`, and skipped requests report reason
`script` in the reports and CLI; runtime variables carry across requests and
iterations.

### 9.1 Current state

- `rustman-cli run` (`crates/rustman-cli/src/main.rs`) already runs a
  collection through `Runner::run` and carries environment changes across
  requests. The options (`args.rs:39`) are `--request`, `--env`, `--var`,
  `--timeout`, `--insecure`, `--no-scripts`, `--json`, `--data-dir`.
- The app has no collection runner UI (the `DEVELOPMENT.md` roadmap item "an
  in-app collection runner can reuse the CLI's loop").

### 9.2 Extract the shared runner

Move the loop out of `rustman-cli/src/main.rs::run` into a reusable function
in `rustman-core` or a new `rustman-runner` module (depends on core only):

```rust
pub struct RunRequest { pub id: String, pub name: String, ... }
pub struct RunReport { pub results: Vec<RequestOutcome>, pub iterations: ... }
pub async fn run_collection(
    transport: &impl HttpTransport,
    host: &impl ScriptHost,
    plan: RunPlan,               // ordered request ids, options
    env: Option<&mut AppEnvironment>,
    progress: impl FnMut(&RequestOutcome),
) -> RunReport;
```

Support:
- **Iterations**: `--iteration-count N`.
- **Data file**: CSV/JSON rows become iteration variables (lowest priority
  above environment? — Bruno: iteration vars are lookups in the active
  iteration; treat them as a runtime layer for that iteration). Parse CSV with
  a small parser (no dependency needed; handle quoted fields) and JSON with
  `serde_json`. The current row is exposed to scripts as `iteration_data()`
  (landed with M4 part 2).
- **Parallel**: `--parallel`, `--concurrency` (spawn N futures; each iteration
  gets its own cloned env/scope; merge the env back sequentially).
- **Tag filter**: `--tags`, `--exclude-tags` over effective tags (folder tags
  inherited).
- **Runner control**: honour `SetNextRequest`, `SkipRequest`, `StopExecution`
  from scripts (M4; landed with M4 part 2, including parallel iterations and
  report skip reasons).
- **Reports**: `--reporter-json <path>`, `--reporter-junit <path>`,
  `--reporter-html <path>`. JSON/JUnit are straightforward serialization; the
  HTML report is a self-contained template (a string with the results table).

### 9.3 CLI flags

Extend `args.rs` and `USAGE`:

```
--csv-file-path <FILE>     Iterate rows of a CSV file as iteration variables
--json-file-path <FILE>    Iterate objects of a JSON array
--iteration-count <N>      Run the collection N times
--parallel                 Run iterations concurrently
--concurrency <N>          Max concurrent iterations
--tags <A,B>               Only requests with one of these tags
--exclude-tags <A,B>       Skip requests with any of these tags
--reporter-json <FILE>
--reporter-junit <FILE>
--reporter-html <FILE>
```

### 9.4 App UI

- A "Run collection" action (collection context menu + a top-bar runner icon),
  a runner dialog: pick requests (checkboxes), environment, iterations, data
  file, run/pause/stop, per-iteration result table, view an iteration's
  request/response, download report.
- Reuse the shared `run_collection` via `Task::perform`, emitting progress
  messages. The app's `JobManager` pattern (`src/jobs/manager.rs`) fits a
  long-running cancellable job.
- Results need somewhere to live: either a transient `RunnerState` on
  `AppState` or saved as history with a run id. Recommend transient + optional
  "open in tab".

**Sizing:** medium. The shared runner extraction is the core; the dialog is UI.

---

## 10. Milestone 7 — Import/export: OpenCollection, HAR, WSDL, Insomnia, OpenAPI

> **Status (Dec 2026, done):** The registry knows eight importers (Postman,
> Rustman, HTTPie export, OpenAPI/Swagger, HAR, Insomnia, WSDL and
> OpenCollection), each with fixtures, focused tests and generated fuzz shapes.
> OpenAPI/Swagger security schemes map to request and collection auth with
> empty credentials and warnings for unsupported schemes. The export module
> writes HAR 1.2, OpenAPI 3.0 and OpenCollection YAML, wired into the export
> dialog with `ExportOptions` secret handling. Legacy `.bru` files stay
> deferred as planned. The Bruno folder importer also accepts a parent folder
> of projects, importing every project found in one batch; each collection
> records its folder as source and can be refreshed from disk through the
> same merge/preview flow as URL sources, with the local path kept out of git
> files and exports.

**Bruno reference:** `converters/*.md`, `opencollection-yaml/*.md`,
`open-api/*.md`.

### 10.1 Current importers

`crates/rustman-formats/src/import/registry.rs::FormatRegistry::standard`
knows Postman, Rustman, HTTPie export, OpenAPI/Swagger, HAR, Insomnia, WSDL
and OpenCollection. `Importer` trait: `name`, `sniff`, `import`. Add new
importers by implementing the trait and registering them in `standard()`. Each
needs fixtures under `crates/rustman-formats/tests/fixtures/` and a `registry`
test asserting the fixture is claimed by exactly one importer (see
`every_fixture_is_claimed_by_exactly_one_importer`).

New importers:

| Format | Module | Notes |
|---|---|---|
| **Bruno / OpenCollection YAML** | `import/opencollection.rs` | `opencollection.yml` + `collection.yml` structure: requests, folders, environments, auth, scripts, vars, settings. Bruno's current format. Also legacy `.bru` (`collection.bru`, `folder.bru`, `request.bru`) — the bru-lang parser is a separate, larger job; scope `.bru` as a follow-up. Uses `serde_yaml` (already a dependency). |
| **HAR** | `import/har.rs` | `log.entries[]` → one request each (method, url, headers, postData). `serde_json`. |
| **WSDL** | `import/wsdl.rs` | Parse XML (`quick-xml` or a hand parser) → operations → SOAP request templates (POST, `SOAPAction`, XML envelope). |
| **Insomnia** | `import/insomnia.rs` | Insomnia export v4 JSON (`_type: "export"`, `resources[]`). |
| **OpenAPI auth mapping** | extend `import/swagger.rs` | Map `components.securitySchemes` (http bearer/basic, apiKey, oauth2) into request `AuthSettings` — the `DEVELOPMENT.md` roadmap item. |

### 10.2 New exporters

Landed in `crates/rustman-formats/src/export/`:

- `export/har.rs`: `log.entries[]` from `ImportedCollection` requests.
- `export/openapi.rs`: an OpenAPI 3.0 document from a collection (paths from
  request URLs, methods, bodies as `requestBody`, auth as
  `securitySchemes` where derivable). Lossy; limits are documented on the
  module and exporter.
- `export/opencollection.rs`: bundled OpenCollection 1.0 YAML so a Rustman
  collection can be opened in Bruno.
- All three are wired into the export dialog
  (`src/ui/layout/dialogs/mod.rs` `export_dialog`) and `ExportOptions`
  (secrets). OpenAPI never writes credential values; HAR and OpenCollection
  follow **Include secrets**.

### 10.3 Tests

- Fixture per format, importer round trips, and fuzz coverage in
  `crates/rustman-formats/tests/fuzz_import.rs`: generated HAR, Insomnia,
  OpenCollection and WSDL shapes, mutated YAML/XML fixtures, deep nesting and
  huge collections, export → import properties and secret stripping.

**Sizing:** medium per format; OpenCollection is the most valuable and the most
work.

---

## 11. Milestone 8 — Response examples and HTML docs

> **Status (Dec 2026, done):** Response examples ship as
> `examples: Vec<ResponseExample>` on `SavedRequest`, with a flat
> `SavedRequestSnapshot` for the request at save time and the
> `collection_description` migration adding `collections.description`
> (folder descriptions live in `GroupData`). The app saves a response from
> the response header, creates examples by hand, shows them as sidebar
> children with Open/Try/Delete, and opens Try in an unlinked tab that keeps
> the collection/folder scope and sends the snapshot without overwriting the
> request. Examples and descriptions ride through git (credential response
> headers and snapshot secrets stripped in commits, restored locally),
> importers/exporters where the format supports descriptions, and refresh
> keeps local descriptions/examples the document lacks. Docs live in
> `rustman-formats::docs::generate_docs`: one standalone HTML file with
> embedded CSS, server-rendered sections and sanitized inline JSON search
> data, available from the collection menu's "Export docs" and
> `rustman-cli docs <SOURCE> --out <FILE> [--title <TITLE>] [--data-dir
> <DIR>]` for a collection file or saved collection.

**Bruno reference:** `send-requests/res-data-cookies/response-examples.md`,
`api-docs/*`, `html-docs/*`.

### 11.1 Response examples

- Domain: `ResponseExample { id, name, request: SavedRequestSnapshot, response:
  { status, status_text, headers, body, body_is_binary, size }, created_at }`.
  Store as `examples: Vec<ResponseExample>` on `SavedRequest` (inside the
  request JSON blob — no schema migration) or as a child request like Bruno
  does. Recommendation: a `Vec` on the request keeps it simple and keeps the
  example tied to its request.
- App: "Save response" button in the response header
  (`src/ui/response/header.rs`) opens a name dialog and appends an example.
  Sidebar shows examples as children of the request; opening one shows a
  read-only view with a "Try" button that opens a new tab with that request
  and sends it.
- "Create example" without sending: a dialog to type status/headers/body.
- Examples feed the mock server (cut scope in 15) and the docs generator.

### 11.2 HTML docs generator

- A function in `rustman-formats` (or a new `rustman-docs` crate):
  `generate_docs(collections, options) -> String` producing a standalone HTML
  file (embedded CSS, inline JSON for search). No runtime dependency on the
  app.
- Source of content: requests (name, method, URL, headers, body, auth
  description), collection/folder/request descriptions, response examples,
  environment variable names (never secret values).
- CLI: `rustman-cli docs <SOURCE> --out <FILE> [--title …]`.
- App: an "Export docs" option in the collection menu.

**Sizing:** examples medium; docs generator medium.

---

## 12. Milestone 9 — Proxy UI and network settings

> **Status (Dec 2026, done without PAC):** Settings → Network & TLS has a
> global proxy mode **Off / System / Custom**, with protocol (HTTP, HTTPS,
> SOCKS4, SOCKS5), hostname, port, optional username/password and bypass list.
> It persists additively as `AppSession.proxy_settings` (omitted in the
> default System mode, so older sessions and goldens stay unchanged) and
> round-trips through the session. Each collection's Inherit / Custom / Off
> setting resolves against the global proxy in the app, shared collection
> runner and CLI; collection proxy passwords are stripped from git commits and
> secrets-off exports and are restored locally on git reads. `rustman-http` pools one
> client per resolved proxy (`ClientPool`): Off calls `no_proxy()`, System
> reads `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`, and Custom builds a
> reqwest proxy (`socks` feature enabled) with optional Basic auth and bypass
> entries; loopback hosts always connect directly, invalid custom settings
> fail with a clear error instead of silently going direct, and SOCKS4 with
> auth is rejected. The app applies the effective proxy to single sends,
> collection runs, source refresh (collection override) and URL import
> (global), and OAuth 2.0 token fetches. `rustman-cli` uses the saved global
> proxy for saved collections and System for collection files, validates every
> effective proxy up front, and applies collection overrides. **PAC**
> (`FindProxyForURL` scripts) is not supported and remains deferred: it needs
> a JS evaluator.
>
> **Certificate policy (Dec 2026, done):** The global "Ignore certificate
> errors" setting can be overridden per collection (Settings → TLS,
> `CollectionSettings.accept_invalid_certs`, additive and omitted when `None`)
> and per request (`SavedRequest`/`Request`/tab state, also additive).
> Resolution is request → collection → global in the app, shared runner and
> CLI; a collection's saved policy change propagates to all its requests and
> open tabs in the same transaction, while request overrides remain editable
> and can reset to inherited. `ClientPool` caches clients per resolved proxy
> and effective policy, and the app applies the policy to sends, collection
> runs, GraphQL introspection, OAuth 2.0 token fetches, source refresh and
> WebSocket connections. `rustman-cli` honors the saved session's global
> policy for saved collections (and `--insecure`) plus collection/request
> overrides; standalone files default to verified TLS. A collection or
> request can either accept invalid certificates while the global setting is
> off or enforce verification while it is on. gRPC remains on hold.

**Bruno reference:** `get-started/configure/proxy-config.md`.

### 12.1 Current state

`crates/rustman-http/src/client.rs::env_proxies` reads `HTTP_PROXY`,
`HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` from the environment only. No UI, no
PAC, no SOCKS, no auth, no collection-level proxy.

### 12.2 Design

Domain (in `rustman-core` or `rustman-http`):

```rust
pub struct ProxySettings {
    pub mode: ProxyMode,           // Off | On | System | Pac { url_or_file }
    pub protocol: ProxyProtocol,   // Http | Https | Socks4 | Socks5
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

pub enum ProxyMode { Off, On, System, Pac { location: String } }
```

- Global proxy in Settings (session or a `settings` table), collection-level
  in `Collection.settings` (`CollectionSettings.proxy`, with an inherit/enabled/
  disabled mode).
- `client.rs`: build the proxy from `ProxySettings` rather than env only; for
  `System`, read the OS proxy (reqwest can use system proxy via its default
  behaviour — verify; or read env on desktop). `Pac` needs a PAC evaluator
  (`FindProxyForURL`) — that is a JS-engine-sized job; recommend **deferring
  PAC** and documenting it, or supporting only a static "use this proxy for
  these hosts" list. `Socks` is supported by reqwest's `Proxy::all("socks5://…")`
  feature (enable reqwest's `socks` feature if not already on).
- Because TLS/proxy settings live on the `Client` (`try_build_client`), changing
  the global proxy rebuilds the client (the app already does this for TLS —
  see `AppState::http_client: OnceCell` and the comment in `src/app/mod.rs`
  about rebuilding). Collection-level proxy means per-collection client or a
  per-request proxy override — reqwest supports `RequestBuilder::proxy`.
- Add `password` to `strip_collection_secrets`.

### 12.3 Tests

- Unit: proxy URL construction from `ProxySettings`.
- Wire: a minimal local HTTP proxy test is heavy; at least assert the
  `Client` builds with each mode. For a real check, a loopback proxy fixture
  like the one-shot server in `wire.rs`.

**Sizing:** medium; PAC is its own large item (defer).

---

## 13. Milestone 10 — Code generator

> **Status (Dec 2026, done):** `rustman-formats::codegen` turns a
> `ResolvedRequest` into a snippet for any `Target`: cURL (delegating to
> `curl::export`), Python `requests`/`httpx`, JavaScript `fetch`/`axios`, Go
> `net/http`, Java `HttpClient`, Rust `reqwest`, PHP cURL, Ruby `Net::HTTP`,
> C# `HttpClient`, Kotlin OkHttp, Swift `URLSession`, and HAR 1.2. Every
> generator shares `Prepared`, so the effective URL/query, auth header
> replacement, default and multipart `Content-Type`s, file fields, GraphQL
> JSON validation and an AWS SigV4 note match the wire request. Snapshot
> fixtures in `crates/rustman-formats/tests/fixtures/codegen/` cover JSON,
> form and multipart bodies for every target, with separate tests for HAR
> validity, auth query keys and invalid GraphQL variables. In the app, the
> URL bar's actions menu (and the command palette) opens the dialog with a
> language picker, copyable preview and **Keep {{variables}}**, reusing the
> cURL modal; Ctrl/Cmd+E still opens it directly on cURL. Inherited
> collection/folder auth and collection headers are applied, and the
> environment fills variables unless they are kept.

**Bruno reference:** `send-requests/REST/code-generator.md`.

- Add `crates/rustman-formats/src/codegen/` (or a new crate) with one
  generator per target: `curl` (already exists in `curl/export.rs`), `python`
  (`requests`/`httpx`), `javascript` (`fetch`/`axios`), `go` (`net/http`),
  `java` (HttpClient), `rust` (`reqwest`), `php`, `ruby`, `csharp`, `kotlin`,
  `swift`, and a `har` variant.
- Input is a `ResolvedRequest` (same as cURL export), so the generators sit
  next to `curl/export.rs` and share the resolved-request plumbing.
- UI: a `</>` button in the URL bar (`src/ui/request/url_bar.rs`) opening a
  dialog with a language dropdown and a copyable snippet (reuse the cURL modal
  in `src/ui/layout/dialogs/mod.rs:358`).
- Tests: snapshot each generator for a representative request (method, URL,
  headers, JSON body, auth, form/multipart).

**Sizing:** medium (mechanical once the first two exist).

---

## 14. Milestone 11 — Secret variables, `.env`, masking

> **Status (Dec 2026, done):** `EnvVariable.secret` values are masked in the
> variables tables and completion, blanked in git commits and every export
> (even with **Include secrets** on), restored locally by `keep_local_*` on
> git reads, and never written to HTML docs. Each collection can name an
> optional `.env` file in Settings → Presets (`CollectionSettings.env_file`,
> additive and omitted when empty); `rustman_core::dotenv` parses it (UTF-8
> BOM, blank/comment lines, optional `export`, `KEY=VALUE` with single/double
> quotes and escapes, inline comments, CRLF) and
> `VariableScope::for_request_with_dotenv` loads it at send time as the lowest
> named layer below global, collection, environment, folder, request and
> runtime variables — `{{process.env.X}}` still reads the OS environment.
> Relative paths resolve against the collection file's directory for CLI file
> sources and the data directory for saved collections and the app; a missing
> file is ignored. Every `.env` entry is treated as secret, and runner
> JSON/JUnit/HTML reports, saved reports, CLI progress output and
> `rustman-cli --json` mask secret and `.env` values as `****`. **Secret
> managers** (Vault, AWS Secrets Manager, Azure Key Vault, GCP Secret Manager,
> 1Password) are not planned: they add network dependencies and auth flows
> contrary to Rustman's offline design.

**Bruno reference:** `secrets-management/*`.

- **Secret variables**: the `secret: bool` flag on `EnvVariable` (0.3). The
  value is stored in the SQLite store (already 0600 + local) but never written
  to git collections, exports, docs, or reports; UI masks it with a reveal
  toggle. This aligns with Rustman's existing "secrets stripped from git and
  kept in SQLite" model — extend `strip_collection_secrets` to cover secret
  environment variables when environments are exported/committed.
- **`.env` file**: an optional per-collection `.env` read at send time, loaded
  as a lowest-precedence layer (`{{process.env.X}}` reads the OS env; a plain
  `{{X}}` can read `.env`). Parse `KEY=VALUE` with quotes/comments.
- **Masking in reports/JSON output**: `rustman-cli --json` and the runner
  reports mask any value equal to a secret variable (`****`).
- **Secret managers** (Vault, AWS, Azure, GCP, 1Password): out of scope for the
  first pass; they add network dependencies and auth flows. Document as
  not-planned.

**Sizing:** medium.

---

## 15. Cut-scope: AI, MCP, Apps, VS Code extension, mock servers

These are large ecosystems and mostly **out of scope** for the porting
effort, because Rustman's value proposition is "native, no webview, no JS
runtime, offline". Recommendations:

| Feature | Recommendation |
|---|---|
| **Bruno AI** | Not planned. Rustman is offline with no accounts. |
| **MCP server** | Possible later: a small binary exposing read/run tools over stdio that shells out to `rustman-cli`/the store. Medium; independent. |
| **Apps** (custom HTML/JS UI) | Conflicts with "no webview". Not planned unless Rustman adds a webview, which it will not. |
| **VS Code extension** | Out of scope for this repo; could call `rustman-cli`. |
| **Mock server** | Medium and useful once response examples (M8) exist: a tiny local HTTP server (a new `rustman-mock` crate using `hyper`/`axum` or a hand-rolled `tokio` listener) serving examples by method+path, with a request log. Optional milestone. |
| **Dev Tools / Timeline** | The console already exists; a timeline of script-triggered HTTP calls implies scripted `fetch`, which the engine does not have. Defer. |
| **GraphQL query builder** | Landed in M5 (see §8.3). |
| **PAC proxy** | Defer (needs a JS evaluator). |
| **Secret managers** (Vault, AWS, Azure, GCP, 1Password) | Not planned: adds network dependencies and auth flows; secret variables and per-collection `.env` files cover M11 offline. |

---

## 16. Cross-cutting: persistence, golden tests, migrations

Every milestone that changes a stored shape must follow the discipline in
`docs/DEVELOPMENT.md`:

1. **Golden tests** (`src/golden_tests.rs`, fixtures in
   `tests/fixtures/golden/`): a changed `SavedRequest`, `AppEnvironment`,
   `Collection`, session or git working tree shape breaks a golden. Fix the
   code, then copy each changing golden to `legacy/<name>_<yyyy_mm>.json`, run
   `RUSTMAN_BLESS=1 cargo test`, re-run without it, and review the diff. Never
   bless to silence a refactor.
2. **SQLite migrations**: append to `MIGRATIONS` in
   `crates/rustman-store/src/schema.rs`. `is_newer` guards a DB written by a
   newer build; add a migration test next to `user_version` tests.
3. **Session**: `app::session::session_from_state` and `restore_settings` in
   `src/app/session.rs` must stay in step; a round-trip test fails otherwise.
   `TabSnapshot::from` in `src/state/tabs.rs` lists request fields by hand —
   add new tab fields there too.
4. **Secrets**: new credential fields go into
   `rustman_core::secrets::strip_collection_secrets` and
   `vcs::keep_local_secrets`, and into export's `include_secrets` logic.
5. **CLI parity**: anything that changes `SendOptions`, the variable scope,
   the auth application, or the runner loop needs the equivalent change in
   `crates/rustman-cli` so `--x` stays in lockstep with the app.
6. **Docs**: update `readme.md`, `docs/DEVELOPMENT.md` (feature-status table +
   roadmap), `docs/scripting.html` (built-ins, syntax, LLM prompt).

---

## 17. Suggested execution order and sizing

Sizes: S (< 1 day), M (a few days), L (a week+), XL (multi-week / multi-PR).

| Order | Milestone | Size | Why this order |
|---|---|---|---|
| 1 | **M2 Per-request settings** | M | Smallest, proves the model→resolve→send path; `RequestTab::Settings` already exists as a stub. |
| 2 | **M0 Foundations + M1 Variables** | L | Variables are the substrate for everything else (auth defaults, dynamic values, runner). Do M0 then core resolver, then UI. |
| 3 | **M4.1–4.2 Scripting basics** (loops, functions, response fields, `SetUrl`/`DeleteHeader`, post-response phase) | L | Closes the biggest functional gap; unblocks runner control. Engine work is in the external repo. |
| 4 | **M6 Collection runner** (shared loop, data files, tags, reports, GUI) | M | Reuses `rustman-cli`'s loop; needs M4's runner-control effects. |
| 5 | **M3 Inherit + OAuth2 (client credentials/password) + SigV4 + WSSE** | L | High-demand auth; secrets pipeline already exists. |
| 6 | **M5 SSE**, then **GraphQL builder** | S + M | SSE is small and high-value (LLM streaming); GraphQL builder is UI work. |
| 7 | **M7 Import/export** (HAR, OpenCollection, WSDL, OpenAPI export) | M each | Compatibility/migration. |
| 8 | **M8 Response examples + docs generator** | M | Useful once runner exists (mock/docs). |
| 9 | **M10 Code generator** | M | Mechanical; low risk. |
| 10 | **M11 Secret variables + `.env` + masking** | M | Builds on M1's `EnvVariable.secret`. |
| 11 | **M12 Proxy UI** (without PAC) | M | |
| 12 | **M5 gRPC** | XL | Standalone; optional. |
| 13 | Digest/NTLM auth, OAuth2 auth code, PAC, OpenCollection `.bru` legacy | L each | Complex flows; defer until the above are shipped. |

### Decisions to confirm before implementation

1. **Auth model shape**: extend `AuthSettings`/`AuthKind` in place (recommended)
   vs. switch to Bruno's `Vec<AuthEntry>`.
2. **Variables storage**: `Vec<EnvVariable>` replacing `HashMap<String,String>`
   (recommended, breaks the old JSON blob but migration is easy) vs. a parallel
   structure.
3. **Typed variable substitution**: keep string interpolation in bodies first
   (recommended) vs. JSON-value substitution for `{{obj.field}}`.
4. **gRPC dependency**: whether adding `tonic`/`prost` to the workspace is
   acceptable given the release-size goal.
5. **Scope of M3**: whether to ship OAuth2 Authorization Code and Digest/NTLM
   in the same pass or defer.
