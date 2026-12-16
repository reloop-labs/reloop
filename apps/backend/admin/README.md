# Admin Service API

`be-admin`, in Rust since 2.0.0 (the TypeScript service it replaced is in git history): the platform admin API behind the Console (`apps/frontend/console`), the support chat (REST and the `/v1/support/ws` socket) and the public startup-program form. Serves `/api/admin` on port 8024. Env vars, Redis keys, NATS subjects and queue groups, error bodies and OpenAPI operationIds are unchanged from the TS service.

All 56 TS operations (plus `GET /v1/overview/metrics`, new in Rust), the support socket, the landing routes and the four NATS subscribers are ported. `app.rs`'s test checks the OpenAPI document against the TS operationIds. The socket is served at the same path but, unlike Elysia, not listed in the OpenAPI document.

Conventions and the porting guide: [RUST.md](../RUST.md).

```bash
bun docker:up                              # Postgres, Redis, NATS
bun run --filter=be-admin dev              # or: cargo run -p be-admin
cargo test -p be-admin                     # unit tests
ADMIN_DB_TESTS=1 cargo test -p be-admin    # plus the tests that write to the local Postgres
cargo clippy -p be-admin --all-targets -- -D warnings
```

## Bootstrap a platform admin

1. Sign up normally (dashboard or console login).
2. Promote your user:

```bash
bun run apps/backend/admin/scripts/promote-admin.ts you@example.com
```

3. Optionally lock public signup with `DISABLE_SIGNUP=true` on the auth service.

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

Groups: `audit`, `credits`, `domains`, `emails`, `inbound`, `organizations` (one file per endpoint; `billing.rs` holds the plan rank and new-domain cap), `overview`, `search`, `sending_ips` (`warmup.rs` is the IP warm-up schedule and state machine), `abuse` (review queue, restrict / lift, shared with the `abuse.suspected` subscriber), `spam` (`spam_check.rs`, `domain_risk.rs` and `psl.rs` port `@reloop/db`'s spam-check, outbound-abuse and domain-risk), `startup_applications` (admin review and the public `POST /startup-applications`), `support` (REST, the `/v1/support/ws` socket, `hub.rs` rooms, `service.rs` shared with sending-ips and the signup welcome), `suppressions`, `suspects`, `users`.

Billing rules other services also need (period dates, prepaid credits, which inboxes a plan cap suspends, plan limits) come from `reloop_service::billing`, `org_plan` and `pricing`, not from this service.

## Behaviour

- **Lists** take `limit` (1–200, default 50; search 1–20, default 8) and `offset` (0–10,000; deeper is a 422, so narrow the filter instead). Ties sort by `id`, so pages never repeat or skip a row. The spam-risk list has no `offset` and scans at most 500 candidate organizations, as in TS.
- **Search terms** are escaped for `ILIKE … ESCAPE '\'`; terms matched against unindexed text (emails and inbound `q`) are capped at 200 characters. They are trimmed only where TS trimmed them (users, suspects, suppressions, startup applications, search, support); domains, inbound, sending IPs and organizations match `q` as sent.
- **Support sends** from customers are limited to 15 a minute per user over REST and every socket together (`admin:support:send:<userId>`, fails open). Over it REST answers 429 and the socket sends an error frame; the fifth limited send on a socket closes it (1008). Slack gets at most one alert per conversation a minute (`admin:slack:support:<conversationId>`), and none while an admin has the conversation open. TS had no limit.
- **Admin identity**: customers see platform admins' messages from a support persona (first name only, `senderUserId: "support"`, no email or avatar), over REST and the socket. TS sent the admin's email and user id to every new user through the signup welcome.
- **Startup form** (`POST /startup-applications`): 5 per client IP an hour, and a 409 while an application from the same email is pending (concurrent sends from one email are serialized with a transaction-scoped advisory lock, so only one is stored). The email is trimmed before its format check (TS answered 422 for surrounding spaces).
- **Admin actions** write their `admin_audit_log` row in the transaction that makes the change, and lock the rows they read (`FOR UPDATE`) inside it. Reads of email content and attachment downloads write the audit row first and return nothing if that fails.
- **Times** are UTC. "Today" in the overview and organization detail starts at UTC midnight.
- **Overview metrics** (`GET /v1/overview/metrics`, added in 2.1.0, no TS counterpart): rolling `7d` / `30d` / `90d` windows ending now, each count paired with the equal window before it. One `email_log` scan (by `created_at`) feeds deliverability, flagged organizations, active senders and first sends; the six queries run concurrently and the response is cached for 60 s per range (`admin:overview:metrics:v1:<range>`). Definitions are in `routes/overview/db.rs`.
- **Abuse (phishing / scams)**: the `abuse.suspected` subscriber (queue group `admin-slack-worker`) stores every event in `abuse_event` (reputation events once per organization and reason per hour). The body excerpt (at most 2,000 characters) and URLs (at most 50, without query or fragment) are kept only for blocked, strong-evidence or `phish:*` events, and an hourly sweep (`routes/abuse/retention.rs`) clears them after 30 days for dismissed or allowed events and after 90 days for all. It then restricts an active organization on strong evidence or on `ABUSE_RESTRICT_BLOCKED_THRESHOLD` (default 3) open phishing blocks within an hour (`ABUSE_AUTO_RESTRICT=false` turns this off). Only blocks carrying the `phish_high` evidence code (the send check's phishing analysis alone rated them high) count: SMS-gateway, bulk-recipient, crypto-token, Rspamd and link-reputation-only blocks never restrict, and reputation events never do. A restriction suspends the organization (every send path refuses suspended organizations), sets `organization.restricted_*`, flags it as a `phishing` suspect, marks its open events `actioned`, writes `organization.abuse.restricted` (no actor for automatic ones, shown as `system`) and publishes `organization.restricted`, which `be-email` turns into a mail to owners and admins. The console reviews them through `/v1/abuse/*`; `lift` reactivates, clears the restriction and suspect flag, dismisses open events and publishes `organization.unrestricted`. Reactivating through `PATCH /v1/organizations/{id}/status` or the spam unblock ends the restriction the same way (`service::end_restriction`: columns, suspect flag, open events dismissed, `organization.unrestricted`). Members read their organization's state from `GET /v1/support/restriction` (`AuthSupport`, so it works while suspended). Logic: `routes/abuse/rules.rs` (pure) and `service.rs` (transactions). Added in 2.2.0. **Deploy order:** migration `0055_abuse_event_and_restriction` (the `abuse_event` table, the `organization.restricted_*` columns and a nullable `admin_audit_log.actor_user_id`) must be applied in production before this version is deployed.
- **Unread support count** (`GET /v1/support/unread-count` and the overview's attention card) counts customer messages after the admin's last read in open conversations. The TS query compared each message with its own id and always answered 0 for admins.
- **Validation errors** keep the status, `code` and field `path`; the message text differs from Elysia's. An unknown `status` filter on startup applications lists nothing (TS answered 500). `POST /v1/credits/topup` takes `amount` as a number or a numeric string, as Elysia's `t.Integer` did.

## Security model

Only users whose `user.role` is `super-admin` reach `/api/admin/v1/*` (`AuthAdmin`); support chat takes any signed-in session (`AuthSupport`). State-changing requests to `/api/admin/v1/*` must come from `BASE_URL`, `CONSOLE_BASE_URL` or `ADMIN_ALLOWED_ORIGINS` (or the same host), and the support socket requires an allowed `Origin`, caps frames at 24 KiB and sockets at 8 per user, and re-checks the session every 30 seconds.

## Known limits

- `routes/spam/psl.rs` and `psl.dat` are copied from the tools service, and `spam_check.rs` / `domain_risk.rs` port `@reloop/db` helpers the mail service also uses. Move them into a shared crate when a second Rust service needs them. `spam_check.rs` reads the Rspamd variables (`RSPAMD_URL`, `KUMOMTA_RSPAMD_URL`, `RSPAMD_OUTBOUND_*`) itself, as the TS helper did.
- The support rooms live in one process, as in TS. More than one replica needs a NATS fan-out first.
