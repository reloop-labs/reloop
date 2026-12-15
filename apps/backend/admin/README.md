# Admin Service API (Rust port)

The Rust port of [`apps/backend/admin`](../admin), built side by side. The TypeScript service stays live until the cutover, which replaces it in one step: same package name (`be-admin`), port (8024), `/api/admin` prefix, env vars, Redis keys, NATS subjects and queue groups, error bodies and OpenAPI operationIds.

Every TS endpoint (56 operations plus the `/v1/support/ws` socket and the landing routes) and all four NATS subscribers are ported. `app.rs`'s test checks the OpenAPI document against the TS operationIds.

Conventions and the porting guide: [RUST.md](../RUST.md).

```bash
bun docker:up                              # Postgres, Redis, NATS
PORT=8124 cargo run -p be-admin            # next to the TS service on 8024
cargo test -p be-admin                     # unit tests
ADMIN_DB_TESTS=1 cargo test -p be-admin    # plus the tests that write to the local Postgres
cargo clippy -p be-admin --all-targets -- -D warnings
```

There is no `package.json` yet: the TypeScript service owns the `be-admin` workspace name, and `bun dev` would start both on port 8024. It is added at cutover, when the TS sources are removed.

## Code layout

```
src/
├── main.rs              boot: env → telemetry → state → startup checks → subscribers → serve
├── app.rs               route table (merges every group) and the OpenAPI document
├── state.rs             AppState
├── config.rs            env vars (admin.config.ts) and constants
├── errors.rs            errors shared by several groups (organization / user not found)
├── models.rs            shared types: timestamps, support message/conversation, the suspect body and the columns it writes
├── extract.rs           JsonBody / QueryParams (ApiError rejections), limit/offset, LIKE escaping, UTF-16 lengths
├── audit.rs             admin_audit_log writer (utils/audit.ts)
├── cache.rs             `admin:` Redis keys, Slack de-duplication
├── health.rs            cached /health check
├── request_origin.rs    allowed origins, CSRF and WebSocket origin checks
├── origin_guard.rs      CSRF guard and credentialed CORS middleware
├── slack.rs             Slack alerts
├── signup_welcome.rs    welcome message in a new user's support thread
├── mime_attachments.rs  attachment extraction from raw MIME (emails)
├── spam_risk.rs         organization spam-risk score (spam)
├── test_db.rs           fixtures for the opt-in database tests (tests only)
├── subscribers/         NATS subscribers, one file per TS subscriber
└── routes/
    ├── landing.rs       GET /, /agent-card.json, /health
    └── <group>/         mod.rs (router + Doc), db.rs, models.rs, errors.rs, and the group's own helpers
```

Groups: `audit`, `credits`, `domains`, `emails`, `inbound`, `organizations` (one file per endpoint; `billing.rs` holds the plan rank and new-domain cap), `overview`, `search`, `sending_ips` (`warmup.rs` is the IP warm-up schedule and state machine), `spam` (`spam_check.rs`, `domain_risk.rs` and `psl.rs` port `@reloop/db`'s spam-check, outbound-abuse and domain-risk), `startup_applications` (admin review and the public `POST /startup-applications`), `support` (REST, the `/v1/support/ws` socket, `hub.rs` rooms, `service.rs` shared with sending-ips and the signup welcome), `suppressions`, `suspects`, `users`.

Billing rules other services also need (period dates, prepaid credits, which inboxes a plan cap suspends, plan limits) come from `reloop_service::billing`, `org_plan` and `pricing`, not from this service.

## Behaviour

- **Lists** take `limit` (1–200, default 50; search 1–20, default 8) and `offset` (0–10,000; deeper is a 422, so narrow the filter instead). Ties sort by `id`, so pages never repeat or skip a row. The spam-risk list has no `offset` and scans at most 500 candidate organizations, as in TS.
- **Search terms** are escaped for `ILIKE … ESCAPE '\'`; terms matched against unindexed text (emails and inbound `q`) are capped at 200 characters. They are trimmed only where TS trimmed them (users, suspects, suppressions, startup applications, search, support); domains, inbound, sending IPs and organizations match `q` as sent.
- **Support sends** from customers are limited to 15 a minute per user over REST and every socket together (`admin:support:send:<userId>`, fails open). Over it REST answers 429 and the socket sends an error frame; the fifth limited send on a socket closes it (1008). Slack gets at most one alert per conversation a minute (`admin:slack:support:<conversationId>`), and none while an admin has the conversation open. TS had no limit.
- **Admin identity**: customers see platform admins' messages from a support persona (first name only, `senderUserId: "support"`, no email or avatar), over REST and the socket. TS sent the admin's email and user id to every new user through the signup welcome.
- **Startup form** (`POST /startup-applications`): 5 per client IP an hour, and a 409 while an application from the same email is pending. The email is trimmed before its format check (TS answered 422 for surrounding spaces).
- **Admin actions** write their `admin_audit_log` row in the transaction that makes the change, and lock the rows they read (`FOR UPDATE`) inside it. Reads of email content and attachment downloads write the audit row first and return nothing if that fails.
- **Times** are UTC. "Today" in the overview and organization detail starts at UTC midnight.

## Security model

Only users whose `user.role` is `super-admin` reach `/api/admin/v1/*` (`AuthAdmin`); support chat takes any signed-in session (`AuthSupport`). State-changing requests to `/api/admin/v1/*` must come from `BASE_URL`, `CONSOLE_BASE_URL` or `ADMIN_ALLOWED_ORIGINS` (or the same host), and the support socket requires an allowed `Origin`, caps frames at 24 KiB and sockets at 8 per user, and re-checks the session every 30 seconds.

## Before cutover

- Run `ADMIN_DB_TESTS=1 cargo test -p be-admin` against the local stack, and compare responses with the TS service on a spare port (RUST.md step 6). None of the SQL has run against Postgres yet.
- `routes/spam/psl.rs` and `psl.dat` are copied from the tools service, and `spam_check.rs` / `domain_risk.rs` port `@reloop/db` helpers the mail service also uses. Move them into a shared crate when a second Rust service needs them. `spam_check.rs` reads the Rspamd variables (`RSPAMD_URL`, `KUMOMTA_RSPAMD_URL`, `RSPAMD_OUTBOUND_*`) itself, as the TS helper did.
- The support rooms live in one process, as in TS. More than one replica needs a NATS fan-out first.
