# Rust backend services

We are moving the Bun/Elysia services in `apps/backend/*` to Rust, one at a time, smallest first. A ported service keeps its name, port, URL prefix, Docker image and API contract, so callers, the proxy and deploys don't change.

`upload` is the first ported service and is the reference: copy its layout.

## Repository layout

```
Cargo.toml                 workspace: members, shared dependency versions
rust-toolchain.toml        stable toolchain + rustfmt/clippy
rustfmt.toml               tabs, like the rest of the repo
crates/
  reloop-service/          shared runtime every Rust service uses (see its README)
apps/backend/
  upload/                  a Rust service (Cargo package `be-upload`)
  <other>/                 still TypeScript until ported
```

Shared Rust code lives in `crates/*`, the counterpart of `packages/*`. As with TypeScript, one service never imports another.

## Service layout

Every Rust service has the same files, so you always know where to look:

```
apps/backend/<service>/
├── Cargo.toml           package `be-<service>`
├── package.json         turbo scripts (dev/build/start/test) that call cargo
├── Dockerfile           builds from the repo root
├── assets/              static responses (landing banner, agent card)
└── src/
    ├── main.rs          boot: env → telemetry → state → startup checks → serve
    ├── app.rs           AppState, the route table, the OpenAPI document
    ├── config.rs        env vars (same names and defaults as the TS service) and constants
    ├── errors.rs        this service's ApiErrors (message + why + fix)
    ├── models.rs        response bodies (with ToSchema) and database rows
    ├── db.rs            every SQL query the service runs
    ├── <client>.rs      external systems: storage.rs (S3), etc.
    ├── <helpers>.rs     pure logic with unit tests (e.g. upload_key.rs)
    └── routes/
        ├── landing.rs   `/`, `/agent-card.json`, `/health`
        └── <group>/     one file per endpoint, named after what it does
```

Read a service in this order: `main.rs`, `app.rs` (the full route table), then the route file for the endpoint you care about.

**Handlers stay thin.** A handler extracts input, checks auth through its argument types, validates, calls `db::*` or a client, and maps failures to an `ApiError`. SQL goes in `db.rs`, response shapes in `models.rs`, and rules worth testing in a pure helper module.

## Writing an endpoint

```rust
/// Delete an uploaded file
///
/// Deletes an uploaded file (soft delete)
#[utoipa::path(delete, path = "/v1/files/{fileId}", tag = "Upload", /* params, responses */)]
pub async fn delete_file(
	State(state): State<AppState>,
	AuthNoOrg(ctx): AuthNoOrg,          // 401 ApiError unless authenticated
	Path(file_id): Path<String>,
) -> ApiResult<Json<MessageResponse>> {
	let Some((owner_id, path)) = db::find_live_owner_and_path(&state.db, &file_id).await
		.map_err(|e| errors::delete_failed(&file_id, e))?
	else {
		return Err(errors::file_not_found(&file_id));
	};
	// ...
}
```

Then register it in `app.rs`: once in `router()` and once in `ApiDoc`'s `paths(...)`.

- **Auth.** Use the extractor matching the Elysia macro the TS route had: `auth` → `Auth`, `authNoOrg` → `AuthNoOrg`, `authKey` → `AuthKey`, `authSession` → `AuthSession`, `authInternal` → `AuthInternal`, `authKeyInternal` → `AuthKeyInternal`, `authAdmin` → `AuthAdmin`. Put it before any body extractor so unauthenticated requests are rejected before the body is read.
- **Errors.** Return `ApiResult<T>`. Deliberate errors are `ApiError::new(status, message).why(..).fix(..)`, usually through a function in `errors.rs`. Unexpected failures go through `ApiError::internal(e)`, which logs the details and returns a generic 500 so internals such as SQL never leak.
- **OpenAPI.** Every public endpoint needs `#[utoipa::path]`. The doc comment's first line becomes `summary` and the rest `description` (AGENTS.md requires both). The spec is served at `/api/<service>/openapi/json` and feeds the public API reference.
- **JSON field names.** Use `#[serde(rename_all = "camelCase")]` so responses match the TypeScript service byte for byte.
- **Timestamps.** Columns are `timestamp` (no time zone) holding UTC. Read them as `NaiveDateTime`, write millisecond precision, and format with `to_rfc3339_opts(SecondsFormat::Millis, true)`, like `Date.toISOString()`.
- **IDs.** Generate them in the app as drizzle's `$defaultFn` did, e.g. `format!("up_{}", cuid2::create_id())`.
- **Outbound HTTP.** Build clients with `reloop_service::http`. It sets the User-Agent other services require and only skips TLS checks when `NODE_ENV=development` is set explicitly.
- **Secrets in logs.** Never log cookies, tokens, API keys or Redis keys that contain them; `RedisCache` already redacts its keys.
- **Logging.** Use `tracing::info!/warn!/error!` with structured fields. `reloop_service::telemetry` ships logs to the same OTLP collector evlog uses.
- **Validation.** Deserialize JSON bodies into typed structs with `serde_path_to_error`, then check what types cannot express (lengths, counts). Return 422 through `ApiError::validation` with JSON-pointer paths (`/name`, `/scope/0/email`). Exact TypeBox wording is not part of the contract. See `api-key/src/validate.rs`.
- **Testable side effects.** Put a cache or bus that a change depends on behind a small trait, as `CredentialCache` and `EventBus` in `api-key/src/credential.rs`, so tests can make it fail and check fail-closed behavior. Tests that use the local stack create their own rows and clean them up even on panic (`api-key/src/tests/support.rs`).

## Security checklist

The TypeScript services got some of these wrong; a port is the time to fix them. `logs` has an example of each.

- **Restricted API keys.** A key with `api_key_scope` rows may only use its domains or addresses. Reads that return email content filter by sender; endpoints that expose the whole organization (audit log, live feeds, contact history) return 403 for such keys. Load the scope once per request (`logs/src/scope.rs`).
- **Identity comes from the database.** Never trust an organization, domain or user named in a payload that travels with a message (`X-Org-ID`, `X-Domain-ID` in Kumo records): look the row up, and skip the event with a warning when the claim disagrees. A query that moves rows between organizations must name the organization they move from in its `WHERE`.
- **`LIKE` / `ILIKE`.** Escape `%`, `_` and `\` in user input and add `ESCAPE '\'`. Bound the length of terms matched against unindexed text (`metadata::text`).
- **Offset pagination.** Cap `page × limit` (10,000 in `logs`) with a 422 that points at `cursor`.
- **Public endpoints.** Anything unauthenticated that touches a dependency, such as `/health`, answers from a short cache, with concurrent callers sharing one in-flight check.
- **WebSockets.** Set `max_frame_size` as well as `max_message_size` (the frame is buffered first), cap sockets per organization and per client, require an allowed `Origin` for cookie-authenticated upgrades, and re-run the auth check on an interval, closing with 1008 when it fails.
- **Audit log redaction.** Match secrets case-insensitively, without a leading word boundary, after percent-decoding, in object keys as well as values, inside `Basic` credentials, and drop the values of secret-named fields (`password`, `token`, `authorization`, ...). Apply it to every stored text column, not only the JSON ones (`logs/src/ingest/redact.rs`).
- **Personal data in logs.** Email addresses are logged at `debug` or not at all.

## Porting a service

1. Read the TS service fully: routes, controllers, models, config, `loader`, and which `@reloop/auth/middleware` plugins and macros it uses.
2. Copy `upload`'s skeleton and rename it. Keep the package name, port, `/api/<service>` prefix, env var names and defaults.
3. Port endpoint by endpoint: same paths, status codes, JSON fields, error messages and auth macro.
4. Port pure logic with unit tests, and turn the TS tests into Rust tests.
5. If the shared crate is missing something the service needs (a new auth variant, NATS, ...), add it to `reloop-service` rather than to the service, so the next port gets it.
6. Run it against the local stack on a spare port next to the TS version and compare responses (see "Running").
7. Replace the Dockerfile (cross-compiling as `upload`'s does; never compile Rust under QEMU) and copy `upload`'s workflow steps for versioned tags. Point `package.json` scripts at cargo, add `crates/**`, `Cargo.toml`, `Cargo.lock` and `rust-toolchain.toml` to the workflow's path filters, give the service a version above its last TS release, and remove the TS sources.

Not every service is a good candidate. `auth` is a wrapper around better-auth and `mcp` around the MCP SDK; both stay in TypeScript. Services built on BullMQ (`webhook`, `campaigns`, `workflow`), the AI SDK or Yjs (`template`, `inbox`), or nodemailer/mailparser (`email`, `domain`, `tools`) need a Rust replacement for that dependency first.

## Versions and Docker tags

Each Rust service has its own version, in its `Cargo.toml` (`version = "2.0.1"`). It is compiled into the binary and reported by `/health`, `/agent-card.json`, the OpenAPI document and the landing banner, so you can always tell which build is running.

**Bump it in every change that ships a new image**, following semver: patch for fixes, minor for new endpoints or fields, major for breaking API changes. Keep `package.json`'s `version` and the service's entry in `bun.lock` equal to it.

CI publishes these Docker tags:

| Tag | Example | Moves? |
| --- | --- | --- |
| Service version | `reloopsh/be-upload:2.0.1` | Never. If the version was already published from another commit, CI fails when the service's own files (its folder and any other non-Rust paths its workflow watches) changed since then, and otherwise skips the build and deploy (a change to shared `crates/`, `Cargo.toml` or `Cargo.lock` alone ships nothing; bump the version when a service should pick it up) |
| Commit | `reloopsh/be-upload:sha-7581a54` | Never |
| `latest` | `reloopsh/be-upload:latest` | Yes, on every build from `main`. Production (Coolify) deploys it |
| Release | `reloopsh/be-upload:0.11.0` | Never. Added when a repo-wide `v0.11.0` tag is pushed; self-host installs pin all services with `RELOOP_VERSION` |

To roll back, deploy an earlier version tag (e.g. `2.0.0`) in Coolify.

## Running

```bash
bun docker:up                        # Postgres, Redis, MinIO, NATS
bun run --filter=be-upload dev       # or: cargo run -p be-upload
cargo test --workspace               # unit tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

`bun dev` starts Rust services through their `package.json` scripts like any other. Each service reads `.env` from its own folder, as before.

## Compatibility contract

Rust and Bun services run side by side and share state, so these must not drift from `@reloop/auth` and `@reloop/cache`. Change both sides together.

| What | Format |
| --- | --- |
| Session cache | `reloop-session:session:token:<token>` → JSON `AuthContext` (`userId`, `organizationId`, `platformRole`, `authType`, `apiKeyId?`) |
| Session index | `reloop-session:session:user:<userId>` → JSON array of tokens |
| API key cache | `reloop-session:apikey:v1:<sha256>` → `{userId, organizationId, apiKeyId, expiresAtMs}`, plus reverse index `apikey:v1:id:<id>` → `{hashedKey}` |
| OAuth cache | `reloop-session:oauth:token:<sha256>`; revocations at `reloop-session:oauth:revoked:<user>:<client>:<org>` |
| Rate limit | Every request counts in two fixed-window counters and is refused when either is over: its client bucket `rl:api:{key,session}:<sha256[..32]>` (or `rl:api:ip:<ip>` without a credential), 600 / 60 s, and `rl:api:ipall:<ip>`, 3000 / 60 s (`API_RATE_LIMIT_IP_MAX`), which stops invented keys each getting a fresh bucket. `ratelimit-*` headers describe the stricter of the two. Exempt: `GET /api/<service>/health`, `GET /api/<service>/healthz`, `GET /healthz` (exact) and the internal secret |
| Failed-auth throttle | `rl:api:authfail:ip:<ip>` counts 401 responses; at 30 / 60 s (`API_AUTH_FAIL_MAX`, `API_AUTH_FAIL_WINDOW_SECONDS`) the IP gets 429 `Too many failed authentication attempts` before any credential lookup. Redis calls have a 250 ms deadline and fail open |
| Client IP | `client_ip` / `clientIp`: `cf-connecting-ip` only with `TRUST_CLOUDFLARE_HEADERS=true` (then the origin must accept traffic from Cloudflare only), else the `x-forwarded-for` entry `TRUSTED_PROXY_HOPS` (1) from the right, i.e. the one our proxy added, else the socket peer. `x-real-ip` is ignored. Normalized: port dropped, `::ffff:a.b.c.d` → IPv4, IPv6 in RFC 5952 form. Use it for anything security-relevant or audited (`ip_address`) |
| Errors | `{code, message, why?, fix?, link, errors?}` |
| Internal calls | `x-internal-secret`, `x-user-id`, `x-organization-id` |
| S3 public access | `upload` sets the bucket policy at startup: public read on `uploads/*` and `templates/*` only (`PUBLIC_PREFIXES` in `upload/src/storage.rs`). Everything else, such as contact exports under `exports/`, is private. Cloudflare R2 has no bucket policies and makes a whole bucket public, so private objects go to `S3_PRIVATE_BUCKET` when it is set (`contacts/src/export/storage.rs`). Add a prefix there before serving a new one by public URL |
