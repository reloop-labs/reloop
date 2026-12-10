# Logs Service API

[Read more about the service](https://reloop.sh/docs/setup/backend/logs)

## Quick Links

- **Documentation**: [Setup Guide](https://reloop.sh/docs/setup/backend/logs)
- **Production API**: [API Base](https://api.reloop.sh/api/logs)
- **OpenAPI Spec**: [OpenAPI](https://reloop.sh/api/logs/openapi)

## Setup

For detailed setup and development instructions, please refer to the [Setup Guide](https://reloop.sh/docs/setup/backend/logs).

This service is written in Rust. Conventions and the porting guide: [RUST.md](../RUST.md).

```bash
bun docker:up               # Postgres, Redis, NATS
cargo run -p be-logs        # serves http://localhost:8016/api/logs
cargo test -p be-logs       # uses the local stack; cleans up after itself
bun run samples             # regenerate assets/code-samples.json
```

## Endpoints

- `GET /api/logs/v1/list`: list activity/audit logs
- `GET /api/logs/v1/{log_id}`: get a single activity log
- `GET /api/logs/v1/emails`: list email delivery logs
- `GET /api/logs/v1/emails/{id}`: get one email log with its events
- `GET /api/logs/v1/emails/stats`: email delivery stats
- `GET /api/logs/v1/emails/contact-activity`: email activity for one contact
- `GET /api/logs/v1/contacts/{contact_id}/history`: a contact's history
- `GET /api/logs/v1/engagement`: engagement metrics
- `POST /api/logs/v1/onboarding/dashboard`: onboarding dashboard data
- `WS /api/logs/v1/ws`: live email log updates (a plain `GET` returns 426)

## Configuration

Besides the usual `PORT`, `NODE_ENV`, `BASE_URL`, `PG_URL`, `REDIS_URL` and `NATS_URL`:

| Variable | Default | Purpose |
| --- | --- | --- |
| `ONBOARDING_TEST_DOMAIN` | unset | Domain the platform sends the onboarding test email from (same value as the email service). `POST /v1/onboarding/dashboard` only claims emails from `onboarding@<this domain>`; unset, it claims nothing. |
| `WS_ALLOWED_ORIGINS` | unset | Comma-separated extra origins (e.g. `http://localhost:3000`) allowed to open `/v1/ws` with a session cookie. `BASE_URL`'s origin is always allowed. API-key and Bearer connections need no `Origin`. |
| `EMAIL_RETENTION_MODE` | `dry-run` | Sent-email retention cron: `dry-run`, `enforce` or `off`. |
| `APP_NAME` | `Reloop` | Brand name in the onboarding email subject. |

**Restricted API keys** (keys limited to sending domains or addresses) only see emails sent from those senders in `/v1/emails*`, `/v1/engagement`, contact activity and log enrichment, and get a 403 from `/v1/list`, `/v1/ws`, contact history and the onboarding handoff (`src/scope.rs`).

**Live updates** (`/v1/ws`): frames and messages are capped at 64 KiB; at most 100 sockets per organization and 10 per API key or user, per instance (429 past that); credentials are re-checked every 60 s and a socket whose key, session or organization no longer holds is closed with 1008 (`src/config.rs`, `src/routes/ws.rs`).

Background work (`src/ingest/`) runs in the same process: NATS subscribers write audit logs (`log.created`) and KumoMTA delivery records (`kumomta.event`), track per-domain sending reputation, and fan email events out to WebSocket clients; four crons clean up and reconcile. At startup the service declares the `kumomta-events` JetStream stream, retrying in the background.

## Code layout

Read `main.rs`, then `app.rs` (routes) or `ingest/mod.rs` (subscribers and crons).

```
src/
├── main.rs              boot: env → telemetry → state → startup checks → ingest::start → serve
├── app.rs               AppState, route table, OpenAPI document (with x-codeSamples)
├── config.rs            env vars (same names and defaults as the TS service)
├── errors.rs            this service's ApiErrors
├── validate.rs          query string, path id and body validation (422 with field paths)
├── models.rs            response bodies and database rows
├── scope.rs             what a restricted API key may read (by sender) or is refused
├── db.rs                SQL behind the HTTP routes; every read scoped to the organization, every list capped
├── js.rs                JavaScript semantics both halves share: ISO timestamps, numbers, truthiness
├── email_status.rs      email_log status / email_event type values, lifecycle order, display status
├── live.rs              WebSocket rooms per organization and the email_log_updated broadcast
├── send_origin.rs       an email's source and the campaign or automation that sent it
├── contact_history.rs   shapes contact audit rows into timeline changes
├── engagement.rs        time zone and best-time heatmap for /v1/engagement
├── engagement_score.rs  per-contact engagement score
├── routes/
│   ├── landing.rs       GET /, /agent-card.json, /health
│   ├── ws.rs            GET /v1/ws: live updates per organization
│   └── logs/            one file per /v1 endpoint above, plus shared pagination (mod.rs)
├── ingest/              background work, no HTTP
│   ├── mod.rs           IngestContext, start(): subscribers, crons, the kumomta-events stream
│   ├── log_subscriber.rs   log.created → activity_log
│   ├── audit_log.rs        one activity_log insert, secrets redacted (redact.rs)
│   ├── kumomta_event.rs    a Kumo record and its pure mapping
│   ├── kumomta.rs          kumomta.event → email_event, email_log status, email.failed
│   ├── reputation/         kumomta.event → per-domain warnings and pauses (rules.rs: thresholds)
│   ├── email_live.rs       email.* → live updates for this instance's clients
│   └── cron/               cleanup_logs, email_retention, reconcile_pending, clear_reputation_suspects
└── tests/               tests against the local stack (Postgres, Redis, NATS)
    ├── support.rs           per-test fixtures with cleanup, shared by every module, HTTP helper
    ├── http.rs              HTTP contract, OpenAPI document, agent card
    ├── logs.rs, emails.rs   the /v1 endpoints
    ├── onboarding.rs, ws.rs onboarding handoff, WebSocket
    ├── scope.rs             restricted API keys
    └── ingest.rs            subscribers and crons
assets/
├── landing.txt          banner served at GET /
├── agent-card.json      discovery card (version set at runtime)
└── code-samples.json    x-codeSamples, generated by scripts/export-code-samples.ts
```

**Code samples:** the public API reference shows per-language samples maintained in [`packages/code-samples/src/logs`](../../../packages/code-samples/src/logs). After changing them, run `bun run samples` here and commit `assets/code-samples.json`; CI fails when it is out of date.

The service version lives in `Cargo.toml` and is the Docker image tag (`reloopsh/be-logs:2.0.0`); bump it in every change that ships. See [Versions and Docker tags](../RUST.md#versions-and-docker-tags).

Auth, rate limiting, security headers, error responses and logging come from the shared [`reloop-service`](../../../crates/reloop-service) crate.

---

## Resources & Community

- **Docs**: [Documentation](https://reloop.sh/docs/setup/backend/logs)
- **Discovery**: [Discovery Spec](https://reloop.sh/api/logs/agent-card.json)
- **OpenAPI**: [OpenAPI Spec](https://reloop.sh/api/logs/openapi)
- **GitHub**: [Source Code](https://github.com/reloop-labs/reloop)
- **Support**: [Get Help](https://reloop.sh/support)
- **Discord**: [Join Chat](https://discord.gg/ZBYwWKY96U)
- **Twitter**: [Follow Us](https://x.com/reloophq)
- **Setup**: [Setup Guide](https://reloop.sh/docs/setup/backend/logs)
