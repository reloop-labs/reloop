# Workflow Service (Rust)

Rust port of [`apps/backend/workflow`](../workflow) (`be-workflow` 2.0.0). It serves the same paths, status codes, JSON and errors under `/api/workflow`, on port 8017. The TypeScript service stays in place until cutover.

[Read more about the service](https://reloop.sh/docs/setup/workflow) · conventions: [RUST.md](../RUST.md)

```bash
bun docker:up                                  # Postgres, Redis, NATS
PORT=8117 cargo run -p be-workflow             # next to the TS service on 8017 (needs WEBHOOK_ENCRYPTION_KEY)
cargo test -p be-workflow                      # unit tests + HTTP contract tests on the local stack (cleans up)
bun scripts/export-assets.ts [--check]         # code samples from packages/code-samples/src/workflow
```

Environment variables are the TS service's (`PORT`, `PG_URL`, `REDIS_URL`, `BASE_URL`, `NODE_ENV`, `NATS_URL`, `RELOOP_INTERNAL_SECRET`, `WEBHOOK_ENCRYPTION_KEY`, `OTEL_*`). `NODE_ENV` unset means production. `WORKBENCH_USER` / `WORKBENCH_PASS` are gone with the BullMQ Workbench UI (`/api/workflow/jobs`). The service refuses to start without a valid `WEBHOOK_ENCRYPTION_KEY`.

## Three subsystems, three BullMQ queues

The queues keep the TS names, job names, ids, data and options (through `reloop_service::jobs`), so TS and Rust workers share them during cutover and nothing has to be drained.

| Subsystem | Code | Queue | Job |
| --- | --- | --- | --- |
| Automations | `routes/`, `graph/`, `engine/` | `automation-queue` | `run_step`, id `auto-step-<stepRunId>` |
| Platform webhooks | `webhooks/` | `webhook-delivery-queue` | `deliver-webhook`, id = delivery id, backoff `webhook-retry` |
| Domain verification | `domain_verification/` | `workflow-queue` | `verify-domain`, id `verify-domain-<domainId>`, backoff `domain-verify` |

## HTTP API

Every route needs `auth` plus `fullAccess`: sessions, OAuth tokens, internal calls and unrestricted API keys pass; an API key restricted to some domains or addresses gets 403 (`access.rs`). POSTs honor `Idempotency-Key` (same Redis records as the TS `idempotencyPlugin`).

```
src/
├── main.rs          boot: secret key check → state → startup checks → workers → serve → drain
├── app.rs           route table, OpenAPI document (Elysia operationIds, x-codeSamples)
├── state.rs         AppState (config, auth, db, redis, bus, http, engine, webhook client, secrets)
├── config.rs        env vars and limits
├── access.rs        FullAccess extractor: Auth + 403 for restricted keys
├── errors.rs        AutomationErrors / CustomEventErrors (TS messages)
├── models.rs        rows, request and response bodies
├── validate.rs      bodies, queries, path ids (422)
├── audit.rs         log.created entries for automation / event changes
├── contact.rs       resolve or create the contact of an enroll / track call
├── db.rs            every SQL query of the routes
├── js.rs            JS coercions graphs rely on (Number(), String(), UTF-16 lengths)
├── graph/           graph.ts, condition.ts, steps.ts (+ their tests)
├── custom_event/    event keys, track property validation
├── routes/
│   ├── landing.rs                 GET /, /agent-card.json, /health
│   ├── automation/
│   │   ├── create.rs              POST   /v1/automations                      201; status "active" activates
│   │   ├── list.rs                GET    /v1/automations                      page / limit ≤ 100
│   │   ├── get.rs                 GET    /v1/automations/{automation_id}
│   │   ├── update.rs              PATCH  /v1/automations/{automation_id}      steps+connections or graph, status, reentry
│   │   ├── delete.rs              DELETE /v1/automations/{automation_id}      soft delete
│   │   ├── activate.rs            POST   /v1/automations/{automation_id}/activate   publishes a version
│   │   ├── pause.rs               POST   /v1/automations/{automation_id}/pause
│   │   ├── enroll.rs              POST   /v1/automations/{automation_id}/enroll     contactId or email
│   │   ├── enrollments.rs         GET    /v1/automations/{automation_id}/enrollments   page or cursor
│   │   ├── enrollment.rs          GET    /v1/automations/{automation_id}/enrollments/{enrollment_id}
│   │   └── metrics.rs             GET    /v1/automations/{automation_id}/metrics?days≤90
│   └── event/
│       ├── create.rs / list.rs    POST / GET /v1/events
│       ├── track.rs               POST   /v1/events/track                     enrolls matching automations
│       └── get.rs / update.rs / delete.rs   /v1/events/{event_id}   (get also takes a key)
├── engine/          automation steps: executor, enroll, queue, worker, sweeper, subscribers
├── webhooks/        webhook dispatch and delivery
└── domain_verification/
```

## Differences from the TypeScript service

- Graph rules (`graphStructureProblems`), the 365-day delay cap, the 100 node / 200 edge caps and the track property caps are the ones from TS commit e9be46d82.
- Activation locks the automation row, publishes exactly the graph it validated (409 if a PATCH changed it in between) and numbers versions inside the lock, so concurrent activations no longer 500.
- Event create and update write the event and its properties in one transaction. A key held by a deleted event is a 409 (was a 500).
- Offset pagination stops at 10,000 items (422; enrollments can keep going with `cursor`). `page` / `limit` outside the TypeBox bounds are 422s.
- Path ids are bounded (255 characters, no control characters). `defaultValue` is bounded at the column's 512 characters (was a 500).
- Automation and event changes publish `log.created` audit entries (TS published none); tracks and enrollments do not.
- `/health` answers from a 5 s cache and also checks NATS.
- `GET|PATCH|DELETE /v1/events/track` answer 405 (Elysia treated `track` as an event id).

## Cutover

- `package.json` is added at cutover, when `apps/backend/workflow` is removed: `apps/backend/*` is a bun workspace glob, and two packages named `be-workflow` would clash in `bun.lock`. Its scripts follow `api-key`'s.
- `.env.dev` / `.env.prod` templates are copied from `apps/backend/workflow` at cutover.
- The CI workflow draft is `scratch/be-workflow-rust.yml`.
