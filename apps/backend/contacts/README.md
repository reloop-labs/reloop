# Contacts Service API (Rust)

[Read more about the service](https://reloop.sh/docs/setup/backend/contacts)

The Rust port of `apps/backend/contacts`: same package name (`be-contacts`), port (8014), `/api/contacts` prefix, env vars and API contract. Until cutover the TypeScript service in `../contacts` is what runs. Conventions and the porting guide: [RUST.md](../RUST.md).

## 🚀 Setup

```bash
bun docker:up                  # Postgres, Redis, NATS, MinIO
cargo run -p be-contacts       # serves http://localhost:8014/api/contacts
cargo test -p be-contacts      # uses the local stack when it is up; skips otherwise
bun scripts/export-code-samples.ts   # regenerate assets/code-samples.json
```

Run it next to the TS service with `PORT=18014 cargo run -p be-contacts` and compare responses.

## Environment

`PORT` (8014), `PG_URL`, `REDIS_URL`, `BASE_URL`, `NODE_ENV`, `NATS_URL`, `PREFERENCES_SECRET`, `EXPORT_DOWNLOAD_SECRET` (falls back to `PREFERENCES_SECRET`), `S3_ENDPOINT`, `S3_ACCESS_KEY`, `S3_SECRET_KEY`, `S3_BUCKET`, `S3_PRIVATE_BUCKET` (exports go there instead of `S3_BUCKET`), `S3_REGION`, `S3_FORCE_PATH_STYLE`, plus the shared ones in [reloop-service](../../../crates/reloop-service/README.md#environment). Boot fails when a secret is empty, or in production when it is the public default.

## 🗂️ Code layout

```
src/
├── main.rs          boot: env → telemetry → config checks → state → startup checks → serve
├── lib.rs           build_state (lazy Redis, Postgres, NATS, S3 clients)
├── app.rs           route table root, idempotency, OpenAPI document (with x-codeSamples)
├── state.rs         AppState
├── config.rs        env vars and secret checks
├── errors.rs        this service's ApiErrors (messages from the TS service)
├── models.rs        the contact row, its enums, ids, timestamps
├── validate.rs      body/email/id/paging validation (422 with JSON pointers)
├── db.rs            queries shared by several modules
├── health.rs        cached /health check
├── export/          export jobs, CSV, S3 file, download tokens, hourly sweep
└── routes/
    ├── mod.rs       where each module is mounted (contact routes twice: legacy and /v1)
    ├── landing.rs   GET /, /agent-card.json, /health
    ├── contact/     contacts CRUD, groups and channels of a contact, stats
    ├── suppression/ POST /suppressions
    ├── export/      /export, /export/email, /exports/{id}, /export/download
    ├── channel/     /v1/channels
    ├── group/       /v1/groups
    ├── property/    /v1/properties
    └── preferences/ /v1/preferences (public, token-authenticated)
assets/
├── landing.txt          banner served at GET /
├── agent-card.json      GET /agent-card.json (version filled in at runtime)
└── code-samples.json    OpenAPI x-codeSamples, keyed by the TS operation ids
```

Each route module exposes `router()` and a `#[derive(OpenApi)]` struct listing its `/v1` operations; `app.rs` merges them. Handlers set `operation_id` to the id the TS service generated (for example `postApiContactsV1Create`), which `assets/code-samples.json` and the docs site key on.

Shared pieces come from `reloop-service`: `kumomta` (Kumo record parsing and the contact outcome of a bounce, complaint or delivery), `email_address` (normalization and the loose email check), `signed_token` (export download links), `unsubscribe` (preference tokens), `s3` (streaming upload and download), `membership`, `scope` (restricted API keys), `audit`, `middleware::idempotency`.
