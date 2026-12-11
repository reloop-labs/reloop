# Webhook Service API (Rust)

Rust port of [`apps/backend/webhook`](../webhook) (`be-webhook` 2.0.0). It serves the same paths, status codes, JSON and errors under `/api/webhook`, on port 8013. The TypeScript service stays in place until cutover.

[Read more about the service](https://reloop.sh/docs/setup/backend/webhook) · conventions: [RUST.md](../RUST.md)

```bash
bun docker:up                                  # Postgres, Redis, NATS
PORT=8113 cargo run -p be-webhook              # next to the TS service on 8013 (needs WEBHOOK_ENCRYPTION_KEY)
cargo test -p be-webhook                       # uses the local stack; cleans up after itself
bun scripts/export-assets.ts [--check]         # event catalog + code samples from the TS packages
```

Environment variables are the TS service's (`PORT`, `PG_URL`, `REDIS_URL`, `BASE_URL`, `NODE_ENV`, `NATS_URL`, `WEBHOOK_ENCRYPTION_KEY`, `OTEL_*`). `NODE_ENV` unset means production. The service refuses to start without a valid `WEBHOOK_ENCRYPTION_KEY`.

The service is the control plane only. `workflow` dispatches and delivers events; this service hands work over on NATS: `webhook.triggered` (trigger) and `webhook.delivery.enqueue` `{deliveryId, attempts}` with `Nats-Msg-Id` = the delivery id (replay; workflow's sweeper picks up rows whose publish was lost).

## Code layout

```
src/
├── main.rs          boot: env → secret key check → telemetry → state → startup checks → serve
├── app.rs           route table, OpenAPI document (Elysia operationIds, x-codeSamples)
├── state.rs         AppState
├── config.rs        env vars and limits
├── errors.rs        this service's ApiErrors (TS messages)
├── models.rs        rows, request and response bodies
├── validate.rs      bodies, queries, ids; URL policy (SSRF classifier at write time)
├── events.rs        webhook event catalog (assets/webhook-events.json)
├── privileged.rs    owner/admin, unrestricted key or internal: secrets and signed events
├── audit.rs         log.created entries, secrets and header values redacted
├── db.rs            every SQL query of the CRUD routes
├── health.rs        cached /health check
├── listen/          `reloop webhooks listen` relay (presence, NATS subjects)
├── routes/
│   ├── landing.rs           GET /, /agent-card.json, /health
│   ├── webhook/
│   │   ├── create.rs        POST   /v1                          plaintext secret returned once
│   │   ├── list.rs          GET    /v1                          cursor or page, 7-day health series
│   │   ├── get.rs           GET    /v1/{webhook_id}             secret masked
│   │   ├── update.rs        PATCH  /v1/{webhook_id}             setting `secret` is privileged
│   │   ├── delete.rs        DELETE /v1/{id}                     soft delete
│   │   ├── secret.rs        GET    /v1/{webhook_id}/secret      reveal (privileged, no-store)
│   │   │                    POST   /v1/{webhook_id}/rotate-secret
│   │   ├── deliveries.rs    GET    /v1/{webhook_id}/deliveries  attempts and replays folded in
│   │   ├── trigger.rs       POST   /v1/trigger                  publishes webhook.triggered (privileged)
│   │   └── retry.rs         POST   /deliveries/{delivery_id}/retry  replay (privileged)
│   ├── test_events/         POST /v1/sign-test-event, /v1/send-test-event
│   └── listen/              /v1/listen/* (hidden from OpenAPI)
└── tests/           HTTP contract against the local stack
```

## Cutover

- `package.json` is added at cutover, when `apps/backend/webhook` is removed: `apps/backend/*` is a bun workspace glob, and two packages named `be-webhook` would clash in `bun.lock`. Its scripts follow `api-key`'s (`cargo run -p be-webhook`, `cargo build --release -p be-webhook`, `cargo test -p be-webhook`).
- `.env.dev` / `.env.prod` templates are copied from `apps/backend/webhook` at cutover.
- Deploy `workflow`'s `webhook.delivery.enqueue` subscriber before this service.
