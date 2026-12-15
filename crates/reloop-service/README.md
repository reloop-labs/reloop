# reloop-service

Shared runtime for Reloop's Rust backend services, the Rust counterpart of `@reloop/auth/middleware` and `@reloop/cache`. A service built on it behaves like a Bun/Elysia service: same auth, errors, rate limits, headers, logs and Redis state.

How to build a service with it: [apps/backend/RUST.md](../../apps/backend/RUST.md).

## Modules

| Module | What it does | TypeScript original |
| --- | --- | --- |
| `server` | `build()` nests routes under `/api/<service>` and installs the middleware below; `serve()` listens with graceful shutdown. WebSocket routes (axum `ws`) pass the middleware: the upgrade request is rate-limited, logged and needs a User-Agent once | each service's `index.ts` |
| `auth` | `Authenticator` and the guard extractors (`Auth`, `AuthNoOrg`, `AuthKey`, `AuthSession`, `AuthInternal`, `AuthKeyInternal`, `AuthAdmin`, `AuthKeyInternalOrSession` (`resolveApiKeyInternalOrSession`: key, internal, session, OAuth); `AuthCollab` and `AuthSupport` in their modules) | `createAuthPlugin` and its macros |
| `auth::apikey` | API key validation with the shared Redis credential cache; key generation (`generate_api_key`, `key_start`, `hash_api_key`) and fail-closed eviction (`revoke` for every revoke, with follow-up evictions at 3 s and 30 s; `invalidate`, `invalidate_by_api_key_id`) | `apikey/validate.ts`, `apikey/helpers.ts`, `credential-cache.ts` |
| `auth::session` | Session cookies via the auth service's `get-session`, cached in Redis | `middleware/session/*` |
| `auth::collab` | `AuthCollab` (`authCollab`): API key, then session with the user's profile (`resolve_session_with_profile`: email, name, image from `get-session`), then OAuth; organization required | `resolve-collab-auth.ts`, `resolveSessionWithProfile` |
| `auth::support` | `AuthSupport` (`authSupport`): session cookie only, organization optional, any signed-in user; `SupportAuth { ctx, is_platform_admin, profile }`. A cached session is ban-checked (TS skipped that) | `resolve-support-session.ts` |
| `auth::oauth` | OAuth access-token (JWT) verification against the auth service's JWKS | `resolve-oauth-auth.ts` |
| `error` | `ApiError`, the `{code, message, why, fix, link}` response | `api-errors.ts` |
| `middleware::rate_limit` | Per-credential and per-IP limits with `ratelimit-*` headers, and the per-IP failed-authentication throttle | `api-rate-limit.ts` |
| `middleware::client_ip` | `client_ip` / `client_ip_from_parts`: the client IP behind our proxy (see the module docs). Use it wherever an IP feeds a limit or an audit log | `client-ip.ts` |
| `middleware::route_limit` | Stricter fixed-window limit a handler applies to a group of routes (raw keys such as `rate-limit:mgmt:<namespace>:<org>:<actor>`) | api-key's `middleware/rate-limit.ts` |
| `middleware::secure_headers` | CSP, HSTS, frame and referrer headers | `secure-headers.ts` |
| `middleware::user_agent` | 400 when `User-Agent` is missing | `require-user-agent.ts` |
| `middleware::request_log` | One log line per request | evlog's Elysia plugin |
| `cache` | `Redis` (one lazy, reconnecting connection) and `RedisCache` (prefixed JSON values; `claim`/`claim_with` (SET NX EX), `get_raw`/`set_raw` and `increment_with_ttl` for raw-string keys shared with TypeScript; raw-key `incr`, `incr_by`, `expire`, `ttl`) | `@reloop/cache/redis-client` |
| `db` | Lazily connected Postgres pool | `@reloop/db/client` |
| `pagination` | Cursor encode/decode for `(created_at, id)` keyset pagination | `@reloop/db/pagination` |
| `bus` | `Bus`, a lazy NATS client (core NATS, JSON body): `publish` (optional `Nats-Msg-Id`), `subscribe` (optional queue group, each message in its own task, at most 32 at once, retries until NATS is up), `ensure_stream` (creates a JetStream stream with `ensureStream`'s settings unless it exists), and event names. Runtime subjects: `subscribe_subject` / `queue_subscribe_subject` return a `Subscription` that unsubscribes on drop; `first_message` subscribes, runs a trigger and waits for one reply or a timeout; `is_valid_subject_token` vets ids before they go into a subject | `@reloop/bus` (`subscribeSubject`, `publishSubject`) |
| `middleware::idempotency` | `Idempotency-Key` on POST: same Redis keys (`idem:*`), fingerprint, 24 h TTL, 409/422/400 answers and `excludePathSuffixes` as TS. Opt-in per service: `Idempotency::new(&redis).exclude_path_suffixes(&[..]).layer(routes)` | `idempotency.ts` |
| `sse` | SSE responses in the TS wire format: `: ping` heartbeat every 15 s, no idle timeout, per-organization and per-user caps (`SseStreams::acquire` → 429), streams end on shutdown | the listen stream in `webhook` |
| `ws` | WebSocket building blocks: `WsConfig` (allowed origins from `BASE_URL` + `WS_ALLOWED_ORIGINS`, `check_origin` for cookie upgrades, `limit` sets `max_frame_size` and `max_message_size`), `WsSockets::acquire` (per-organization and per-client caps → 429, `WsSlot` freed on drop), `Liveness` (protocol ping, idle timeout, periodic re-auth, shutdown), `still_authorized`, 1008 close helpers | `logs`' live feed (`routes/ws.rs`) |
| `audit` | `log.created` audit entries (`AuditResource` says what to drop and redact), `RequestInfo` extractor | each service's `audit-log.ts` |
| `redact` | Secret redaction for audit payloads (API keys anywhere, secret-named fields) | `logs`' ingest redaction |
| `kumomta` | `KumoRecord`: a Kumo log record as raw JSON (`kind`, `recipient`, headers/meta, `email_log_id_claim`, `claims_match` against the `email_log` row, over-quota checks, timestamps), `resolve_email_log_id`, and `contact_outcome` (delivered / bounced / spam and the suppression reason) | the kumomta subscribers in `logs` and `contacts` |
| `email_address` | `normalize` (JS `trim` + lowercase, the stored form of contact emails), `normalize_list`, the models' loose `is_valid` pattern with JS `\s`, `js_length` (UTF-16 units, TypeBox `maxLength`) | contacts' `utils/email.ts` and model regex |
| `signed_token` | `sign` / `verify` of `<base64url JSON>.<base64url HMAC-SHA256>` tokens, byte-identical to the TS signer (golden vectors), constant-time check | contacts' `export-token.utils.ts` |
| `membership` | `is_member(db, user, org)` | `member` lookups |
| `s3` (feature `s3`) | `S3Config::from_env` (the `S3_*` vars), `S3Storage`: `put`, `get_stream` (for `Body::from_stream`), `delete`, `delete_older_than`, and `multipart()` → `MultipartWriter` that uploads in 5 MB parts | `@aws-sdk/client-s3`, contacts' `export-storage.ts` |
| `shutdown` | Process-wide shutdown signal fired by `serve` on SIGTERM, so long-lived responses end | — |
| `mail` | `SystemMailer` (object-safe) and `Mailer`: platform mail through the Reloop mail API (timeout, `Idempotency-Key`, backoff on 429/5xx), an SMTP relay via `lettre` (pooled; implicit TLS with `SMTP_SECURE`, STARTTLS required with credentials) or Mailpit in development; transport resolution; `format_from` / `sanitize_subject` for header-safe user text | email's `utils/{email,email-transport,address,sender-domain,tls}.ts` |
| `brand` | `resolve_app_name`, `app_name()` | `@reloop/brand` |
| `health` | `CachedCheck`: a short-lived shared result for public `/health` checks | logs' `CachedCheck` |
| `cron` | `spawn(name, pattern, job)`: croner patterns in UTC, runs never overlap, failures logged | `@elysiajs/cron` |
| `jobs` | BullMQ queues and workers over the official BullMQ Rust client (`bullmq-official` 1.5.4, same Lua scripts as Node), wire-compatible with Node `bullmq` 5.74.1 (`tests/bullmq_interop.rs` checks both directions and mixed workers on one queue): `connection()` from `REDIS_URL`, typed `Queue<T>` via `open_queue`, `spawn_worker` (typed job data, concurrency, custom backoff strategy such as `webhook-retry` via `backoff_strategy`, fallback `Retention`, stop on the shutdown signal with a grace), `exponential` / `keep` written as Node writes them. Retention is native (`removeOnComplete` / `removeOnFail` in job opts) | `bullmq` |
| `pricing` | Plan catalog: `PlanId` (`parse` = `isPlanId`), `PlanLimits` (camelCase, as stored on the organization), `get_plan_limits`, `apply_plan_change`, and `StoredPlanLimits::resolve` for rows that predate a field | `@reloop/pricing`'s `catalog.ts` |
| `billing` | Billing rules in integers: `add_months_utc` / `advance_period` (period math), `usable_prepaid_credits`, `utc_day_start`, credit packs (`is_valid_credit_pack_size`, `credit_pack_price_cents`), `close_period_snapshot`, `plan_display_name`, `base_price_usd`, `map_polar_subscription_status`, `is_self_hosted`, `now_millis` / `iso` | `@reloop/db/billing-period`, `reserve-send-credits` helpers, `@reloop/pricing`, `@reloop/db/self-hosted` |
| `org_plan` | Billing rows (`OrgPlanRow`, `OrgCreditsRow`, `OrgSubscriptionRow`, `OrgBillingRow`, `*_COLUMNS`), `insert_ledger_entry`, `apply_limits_to_org_plan`, `change_org_plan`, `close_billing_period`, `refill_credits_from_plan`, `downgrade_org_to_free`, `sync_inboxes_to_plan_cap`; every function takes `&mut PgConnection` (pass a transaction) | `@reloop/db/org-plan-change`, `inbox-plan-cap` |
| `scope` | Restricted API keys' from-address scope: `SenderScope` (`load`, `for_caller`, `allows_address`, `push_address_filter` SQL) | `@reloop/db/api-key-scope`, campaigns' `lib/campaign/scope.ts` |
| `unsubscribe` | Preferences tokens byte-identical to the TS (sign, verify with `allow_expired`), unsubscribe/preferences/one-click URLs, `List-Unsubscribe` headers, tracking-domain base resolver, `tracking_base_url`, `validate_secret` | `@reloop/db/unsubscribe`, contacts' `preferences/token.utils.ts` |
| `openapi` | `/openapi/json` and the Scalar UI at `/openapi` | `@elysiajs/openapi` |
| `telemetry` | `tracing` to stdout, and to OTLP when `OTEL_EXPORTER_OTLP_ENDPOINT` is set | evlog with the OTLP drain |
| `config` | Env helpers and `sanitize_internal_secret` | `internal-secret.ts` |

Redis keys and values must stay identical to the TypeScript side. The list is in the compatibility contract in [RUST.md](../../apps/backend/RUST.md#compatibility-contract).

## Environment

| Variable | Used by |
| --- | --- |
| `NODE_ENV` | `production` enables HSTS, JSON logs and TLS verification for internal calls, and rejects the default internal secret |
| `AUTH_INTERNAL_BASE_URL` | Optional internal URL of the auth service (defaults to the service's `BASE_URL`) |
| `RELOOP_INTERNAL_SECRET` | Internal service-to-service auth and rate-limit bypass |
| `API_RATE_LIMIT_MAX`, `API_RATE_LIMIT_WINDOW_SECONDS` | Rate limit per credential, or per IP without one (600 per 60 s) |
| `API_RATE_LIMIT_IP_MAX` | Rate limit per client IP over all its requests (3000 per window) |
| `API_AUTH_FAIL_MAX`, `API_AUTH_FAIL_WINDOW_SECONDS` | 401 responses per client IP before it gets 429 (30 per 60 s) |
| `TRUSTED_PROXY_HOPS` | Proxies in front of the service; the client IP is the `x-forwarded-for` entry this many from the right (default 1; `0` uses the socket address) |
| `TRUST_CLOUDFLARE_HEADERS` | `true` to take the client IP from `cf-connecting-ip`. Only safe when the origin accepts traffic from Cloudflare alone (default off) |
| `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_HEADERS` | Log export |
| `RUST_LOG` | Log filter (default `info`) |
