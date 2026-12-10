# reloop-service

Shared runtime for Reloop's Rust backend services, the Rust counterpart of `@reloop/auth/middleware` and `@reloop/cache`. A service built on it behaves like a Bun/Elysia service: same auth, errors, rate limits, headers, logs and Redis state.

How to build a service with it: [apps/backend/RUST.md](../../apps/backend/RUST.md).

## Modules

| Module | What it does | TypeScript original |
| --- | --- | --- |
| `server` | `build()` nests routes under `/api/<service>` and installs the middleware below; `serve()` listens with graceful shutdown | each service's `index.ts` |
| `auth` | `Authenticator` and the guard extractors (`Auth`, `AuthNoOrg`, `AuthKey`, `AuthSession`, `AuthInternal`, `AuthKeyInternal`, `AuthAdmin`) | `createAuthPlugin` and its macros |
| `auth::apikey` | API key validation with the shared Redis credential cache; key generation (`generate_api_key`, `key_start`, `hash_api_key`) and fail-closed eviction (`revoke` for every revoke, with follow-up evictions at 3 s and 30 s; `invalidate`, `invalidate_by_api_key_id`) | `apikey/validate.ts`, `apikey/helpers.ts`, `credential-cache.ts` |
| `auth::session` | Session cookies via the auth service's `get-session`, cached in Redis | `middleware/session/*` |
| `auth::oauth` | OAuth access-token (JWT) verification against the auth service's JWKS | `resolve-oauth-auth.ts` |
| `error` | `ApiError`, the `{code, message, why, fix, link}` response | `api-errors.ts` |
| `middleware::rate_limit` | Per-client limit with `ratelimit-*` headers | `api-rate-limit.ts` |
| `middleware::route_limit` | Stricter fixed-window limit a handler applies to a group of routes (raw keys such as `rate-limit:mgmt:<namespace>:<org>:<actor>`) | api-key's `middleware/rate-limit.ts` |
| `middleware::secure_headers` | CSP, HSTS, frame and referrer headers | `secure-headers.ts` |
| `middleware::user_agent` | 400 when `User-Agent` is missing | `require-user-agent.ts` |
| `middleware::request_log` | One log line per request | evlog's Elysia plugin |
| `cache` | `Redis` (one lazy, reconnecting connection) and `RedisCache` (prefixed JSON values) | `@reloop/cache/redis-client` |
| `db` | Lazily connected Postgres pool | `@reloop/db/client` |
| `pagination` | Cursor encode/decode for `(created_at, id)` keyset pagination | `@reloop/db/pagination` |
| `bus` | `Bus`, a lazy NATS publisher (core NATS, JSON body, optional `Nats-Msg-Id`), and event names | `@reloop/bus` |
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
| `API_RATE_LIMIT_MAX`, `API_RATE_LIMIT_WINDOW_SECONDS` | Rate limit (600 per 60 s) |
| `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_HEADERS` | Log export |
| `RUST_LOG` | Log filter (default `info`) |
