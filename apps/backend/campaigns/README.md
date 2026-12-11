# Campaigns Service (Rust)

The Rust port of [`apps/backend/campaigns`](../campaigns): broadcast campaigns, their recipients and engagement stats, under `/api/campaigns` on port 8027. Cargo package `be-campaigns`, image `reloopsh/be-campaigns`. The TypeScript service stays the deployed one until cutover; this folder is renamed over it then (see [RUST.md](../RUST.md#porting-a-service)).

- Docs: https://reloop.sh/docs/setup/backend/campaigns
- OpenAPI: `/api/campaigns/openapi/json`

## Layout

```
src/
├── main.rs        boot: env → telemetry → state → engine workers → serve
├── state.rs       AppState (shared with the engine)
├── app.rs         route table and OpenAPI document
├── config.rs      env vars (same names and defaults as the TS service)
├── errors.rs      CampaignErrors (message + why + fix)
├── models.rs      rows, request and response bodies
├── db.rs          every SQL query of the HTTP surface
├── validate.rs    bodies, queries and path ids → 422 with JSON pointers
├── scope.rs       restricted API keys (on reloop_service::scope)
├── audit.rs       `log.created` entries, PII removed
├── health.rs      cached /health
├── routes/        one file per endpoint
└── engine/        the send engine (jobs, snapshot, send loop, mail, NATS)
```

## Endpoints

| Method | Path | Audit event |
| --- | --- | --- |
| POST | `/v1/create` | `campaign.created` |
| GET | `/v1/list` | |
| GET / PATCH / DELETE | `/v1/{id}` | `updated`, `deleted` |
| POST | `/v1/{id}/send`, `/resume` | `sent`, `resumed` |
| POST | `/v1/{id}/schedule`, `/unschedule`, `/cancel`, `/duplicate`, `/test` | `scheduled`, `unscheduled`, `cancelled`, `duplicated`, `test_sent` (new) |
| GET | `/v1/{id}/recipients` | |

Paths, status codes, JSON fields, error messages and OpenAPI operation ids match the TS service. POSTs honour `Idempotency-Key` (shared Redis records with the TS plugin).

## Differences from the TypeScript service

Deliberate, mostly from the security review in `scratch/port-plans/campaigns.md` §5:

- **Validation.** Every text field is bounded (`previewText` 1,000; `replyTo`, `audienceTargetName`, CSV items 255; `contentHtml` 5 M characters; `content` 5 MB of JSON; test `variables` 200 entries). Over-long values were 500s from the database. Errors are 422 with JSON-pointer `errors`; the TypeBox wording isn't reproduced. `null` for an optional field is a 422, as in TypeBox.
- **Pagination.** `page × limit` over 10,000 is a 422 pointing at `cursor`. `limit < 1` and fractional `page` are 422s (TS returned 500 or an empty page). `page < 1` and `limit > 100` are still clamped as in TS.
- **Recipients stats.** `clickedTotal` is the real number of click events and `links` the real per-URL counts. TS inflated `clickedTotal` to 1.5 × clicked and redistributed the link counts to match (§5.11). `links` is capped at 1,000 URLs. Ties in the clicked sort are broken by id.
- **Audit log.** `csvEmails`, `content`, `contentHtml` and test `variables` are replaced with `[REDACTED]` in the request body and response metadata (PII and NATS's 1 MB limit). Schedule, unschedule, cancel, duplicate and test sends are audited.
- **Create with `scheduledAt`.** The campaign is stored as a draft until its audience checks out and the start is queued. A failure soft-deletes it, so a 400 never leaves behind a campaign that the engine would send.
- **From domain.** Read after the *last* `@` (TS read after the first); soft-deleted domains no longer count. Pending domains are still accepted, as in TS; mail re-checks.
- **Org isolation.** Every statement names the organization; the `email_log` join checks it too.
- **Duplicate.** Long names are shortened so `"<name> (Copy)"` fits the column (TS returned 500).
- **Path ids** over 255 characters or with control characters are a 422.
- **/health** is answered from a 5 s cache shared by concurrent callers and also checks Redis.
- **Engine unavailable** (queue down on send/schedule/resume) is a 503; a send puts the campaign back to its previous status.

## Running

```bash
cargo run -p be-campaigns                      # port 8027 (PORT=18027 next to TS)
CARGO_INCREMENTAL=0 cargo test -p be-campaigns # tests use the local Postgres and Redis
bun scratch/campaigns-parity.ts                # TS vs Rust side by side
```

Cutover: add `package.json` (turbo scripts calling cargo; the name must be `be-campaigns` once the TS folder is gone) together with its `bun.lock` entry, and move `scratch/be-campaigns-rust.yml` to `.github/workflows/be-campaigns.yml`.
