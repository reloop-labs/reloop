# Inbox Service

`be-inbox`, in Rust since 2.0.0 (the TypeScript service it replaced is in
git history). It covers agent mailboxes on the Dovecot mail store (threads, messages,
labels, notes, drafts), sends and replies through the mail service,
scheduled sends with an undo window, AI compose, the live `/v1/ws` socket
and Dovecot's `/internal/mail-events` hook.

Unchanged from the TypeScript service: port (`PORT`, 8028), `/api/inbox` prefix, env vars and defaults, Redis keys,
NATS subjects and payloads, the `pending-outbound` cron, error bodies
(`message`, `why`, `fix`, `link`) and OpenAPI operationIds, summaries and
tags. See [`apps/backend/RUST.md`](../RUST.md).

```bash
bun docker:up                              # Postgres, Redis, NATS, Dovecot
bun run --filter=be-inbox dev             # or: cargo run -p be-inbox
cargo test -p be-inbox                     # INBOX_DB_TESTS=1 adds the database tests
bun apps/backend/inbox/scripts/export-assets.ts --check   # code samples up to date
```

## Endpoints

Every endpoint uses `Auth` (the TS `auth: true` macro: session, API key,
OAuth token or internal secret). Restricted API keys
(`api_key_scope` rows) are then checked against the mailbox, thread,
message or address (`scope.rs`, the TS `lib/api-key-mailbox-scope.ts`).

| Method | Path | Handler |
| --- | --- | --- |
| GET | `/v1/mailboxes/list` | `routes/mailboxes/list_mailboxes.rs` |
| GET | `/v1/mailboxes/selected` | `routes/mailboxes/get_selected_mailbox.rs` |
| PUT | `/v1/mailboxes/selected` | `routes/mailboxes/save_selected_mailbox.rs` |
| GET | `/v1/mailboxes/{id}` | `routes/mailboxes/get_mailbox.rs` |
| PATCH | `/v1/mailboxes/{id}` | `routes/mailboxes/update_mailbox.rs` (re-activation checks the inbox quota) |
| DELETE | `/v1/mailboxes/{id}` | `routes/mailboxes/delete_mailbox.rs` (purges Dovecot, publishes `mailbox.deleted`) |
| POST | `/v1/mailboxes/create` | `routes/mailboxes/create_mailbox.rs` (inbox quota, publishes `mailbox.created`) |
| GET | `/v1/messages` | `routes/messages/list_messages.rs` (limit 100, max 200) |
| GET | `/v1/messages/sent` | `routes/messages/list_sent_messages.rs` (newest 50) |
| POST | `/v1/messages/batch` | `routes/messages/batch_get_messages.rs` (≤ 100 ids) |
| GET | `/v1/messages/{id}` | `routes/messages/get_message.rs` |
| PATCH | `/v1/messages/{id}` | `routes/messages/update_message.rs` |
| DELETE | `/v1/messages/{id}` | `routes/messages/delete_message.rs` |
| GET | `/v1/messages/{id}/raw` | `routes/messages/get_raw_message.rs` |
| PATCH | `/v1/messages/{id}/read` | `routes/messages/mark_message_read.rs` |
| PATCH | `/v1/messages/{id}/star` | `routes/messages/toggle_message_star.rs` |
| GET | `/v1/messages/{id}/attachments/{attachmentId}` | `routes/messages/get_message_attachment.rs` |
| GET | `/v1/messages/{id}/attachments/{attachmentId}/content` | `routes/messages/get_message_attachment_content.rs` (bytes, or 302 for `eml_` attachments) |
| POST | `/v1/messages/send` | `routes/compose/send_message.rs` (now, or queued with `scheduledAt` / `undoWindowSeconds`) |
| POST | `/v1/messages/pending/{id}/cancel` | `routes/compose/cancel_pending.rs` |
| POST | `/v1/messages/{id}/reply` | `routes/compose/reply_to_message.rs` |
| POST | `/v1/messages/{id}/reply-all` | `routes/compose/reply_all_to_message.rs` |
| POST | `/v1/messages/{id}/forward` | `routes/compose/forward_message.rs` |
| GET | `/v1/threads` | `routes/threads/list_threads.rs` (limit 50, max 200) |
| POST | `/v1/threads/batch` | `routes/threads/batch_threads.rs` (1–100 ids) |
| GET | `/v1/threads/{id}` | `routes/threads/get_thread.rs` |
| PATCH | `/v1/threads/{id}` | `routes/threads/update_thread.rs` |
| DELETE | `/v1/threads/{id}` | `routes/threads/delete_thread.rs` |
| GET | `/v1/threads/{id}/attachments/{attachmentId}` | `routes/threads/get_thread_attachment.rs` |
| PATCH | `/v1/threads/{id}/read` | `routes/threads/mark_thread_read.rs` |
| PATCH | `/v1/threads/{id}/star` | `routes/threads/toggle_thread_star.rs` |
| POST | `/v1/threads/{id}/archive` | `routes/threads/archive_thread.rs` |
| POST | `/v1/threads/{id}/trash` | `routes/threads/trash_thread.rs` |
| POST | `/v1/threads/{id}/restore` | `routes/threads/restore_thread.rs` |
| POST | `/v1/webhooks` | `routes/webhooks/create_webhook.rs` (no `Idempotency-Key` replay: the response has the signing secret) |
| GET | `/v1/webhooks` | `routes/webhooks/list_webhooks.rs` |
| GET | `/v1/webhooks/{webhook_id}` | `routes/webhooks/get_webhook.rs` |
| PATCH | `/v1/webhooks/{webhook_id}` | `routes/webhooks/update_webhook.rs` |
| DELETE | `/v1/webhooks/{webhook_id}` | `routes/webhooks/delete_webhook.rs` |
| GET | `/v1/webhooks/{webhook_id}/deliveries` | `routes/webhooks/list_webhook_deliveries.rs` |
| POST | `/v1/webhooks/deliveries/{delivery_id}/retry` | `routes/webhooks/retry_webhook_delivery.rs` |
| GET | `/v1/labels` | `routes/labels/list_labels.rs` |
| POST | `/v1/labels` | `routes/labels/create_label.rs` |
| PATCH | `/v1/labels/{id}` | `routes/labels/update_label.rs` |
| DELETE | `/v1/labels/{id}` | `routes/labels/delete_label.rs` |
| GET | `/v1/labels/{id}/threads` | `routes/labels/list_label_thread_ids.rs` |
| GET | `/v1/labels/threads/{threadId}` | `routes/labels/list_thread_labels.rs` |
| POST | `/v1/labels/threads/{threadId}/assign` | `routes/labels/assign_label.rs` |
| POST | `/v1/labels/threads/{threadId}/unassign` | `routes/labels/unassign_label.rs` |
| GET | `/v1/notes` | `routes/notes/list_notes.rs` |
| POST | `/v1/notes` | `routes/notes/create_note.rs` |
| PATCH | `/v1/notes/{id}` | `routes/notes/update_note.rs` |
| DELETE | `/v1/notes/{id}` | `routes/notes/delete_note.rs` |
| POST | `/v1/notes/reorder` | `routes/notes/reorder_notes.rs` |
| GET | `/v1/drafts` | `routes/drafts/list_drafts.rs` |
| POST | `/v1/drafts` | `routes/drafts/create_draft.rs` |
| GET | `/v1/drafts/{id}` | `routes/drafts/get_draft.rs` |
| PATCH | `/v1/drafts/{id}` | `routes/drafts/update_draft.rs` |
| DELETE | `/v1/drafts/{id}` | `routes/drafts/delete_draft.rs` |
| POST | `/v1/ai/subject` | `routes/ai/generate_subject.rs` |
| POST | `/v1/ai/update-subject` | `routes/ai/update_subject.rs` |
| POST | `/v1/ai/compose` | `routes/ai/generate_compose.rs` (streams `text/plain`) |
| POST | `/v1/ai/reply` | `routes/ai/generate_reply.rs` (streams `text/plain`) |
| GET | `/v1/ws` | `routes/ws/mod.rs` (WebSocket; not in the OpenAPI document) |
| POST | `/internal/mail-events` | `routes/internal/mod.rs` (Dovecot hook, `x-internal-secret`, hidden) |

Plus `/` and `/health` (`routes/landing.rs`), both public and hidden. Trailing
slashes are trimmed before routing, so `/v1/messages/` (the TS spelling, as
in the OpenAPI document) and `/v1/messages` are the same route.

The webhook routes forward to `${BASE_URL}/api/webhook…` with the caller's
`x-api-key` and `cookie`. Sends, replies, forwards and the cron call
`${BASE_URL}/api/mail/v1/send`. Inbound mail to the deliverability tester's
addresses is posted to `${BASE_URL}/api/tools/v1/deliverability-test/inject`.

## NATS, cron and Redis

| What | Where |
| --- | --- |
| Publishes `mailbox.created` / `mailbox.deleted` `{mailboxId, organizationId, email}` | create / delete mailbox |
| Publishes `inbox.inbound_received` (the TS payload) once per new `inbound_email` row | `mailstore/events.rs`, from `/internal/mail-events` |
| Ensures the `kumomta-inbound` JetStream stream (`kumomta.inbound_received`) at boot | `main.rs` (`utils/loader.ts`) |
| `pending-outbound` cron, every 15 s (`*/15 * * * * *`): claims up to 50 due rows with `FOR UPDATE SKIP LOCKED` (rows stuck in `sending` for 5 min are retried), re-checks the queuing API key, sends with the internal secret | `cron.rs`, `pending_send.rs` |
| Redis: session/API key cache (TTL 5 s), rate limits, `Idempotency-Key` records | `reloop_service` (shared with every service) |

There are no subscribers and no BullMQ queues. WebSocket rooms are
in-process (`rooms.rs`), as in TS.

## Layout

| Area | Files |
| --- | --- |
| Boot, routes, OpenAPI | `main.rs`, `app.rs` (merges every group's `router()` and `Doc`; checks operations against `fixtures/ts-openapi.json`) |
| State, env, errors | `state.rs`, `config.rs` (`inbox.config.ts`), `errors.rs` (`lib/errors.ts`), `models.rs` |
| Request parsing | `extract.rs` (`JsonBody`, `QueryParams`), `de.rs` (TypeBox optional / nullable fields), `js.rs` (JavaScript `Number()`, `.length`, `.slice`, `trim`, `parseFloat` semantics) |
| API key scope, quota | `scope.rs`, `inbox_quota.rs` (`lib/inbox-quota.ts`) |
| Sending | `mail_send.rs` (`messages.helper.ts`), `pending_send.rs`, `cron.rs`, `outbound_attachments.rs`, `inbound_attachment_content.rs`, `attachment_response.rs`, `attachments.rs` |
| Live updates | `rooms.rs` (`rooms/inbox.rooms.ts`), `routes/ws/` |
| Mail store | `mailstore/` (`lib/mailstore/*`): `access` (mailbox lookups), `message_index` (per-mailbox index from doveadm), `content` (bodies and attachments), `threads`, `serialize`, `service`, `events`, `ids`, `mime/` (the mailparser port) |
| Other | `deliverability_tester.rs`, `health.rs` |
| Route groups | `routes/<group>/`: `mod.rs` (router + Doc), one file per endpoint, `db.rs`, `models.rs`, `errors.rs` |

`crates/reloop-mailstore` is the Rust `@reloop/mailstore` (doveadm HTTP
client, IMAP APPEND saves, `inb_`/`thr_`/`att_` ids), shared with the mail
service.

## Changes from the TypeScript service

Contract-level differences. Everything not listed here is meant to behave as
in TS.

**Security and limits** (RUST.md checklist):

- **WebSocket.** A cookie-authenticated upgrade from a disallowed `Origin`
  gets 403. At most 100 sockets per organization and 10 per client (429).
  Frames and messages are capped at 64 KiB (Bun allowed 16 MB). The server
  pings every 30 s and closes a socket that has been silent for 120 s.
  Credentials are re-checked every 60 s, and the socket closes with 1008
  `Unauthorized` when they fail or the organization changed. Shutdown
  closes with 1001. A GET without an upgrade gets a 426 JSON error. If
  loading the API key scope fails at connect, the socket closes with 1011;
  TS left it open but never joined it to a room.
- **`/health`** answers from a 5 s cache and names only the dependency that
  failed (TS returned the raw error message). It also reports `version`.
- **Outbound TLS.** TLS is verified unless `NODE_ENV=development` is set
  explicitly (`reloop_service::http`). TS turned verification off for every
  call whenever `NODE_ENV` was not `production`.
  `NODE_TLS_REJECT_UNAUTHORIZED` is read but not applied. The IMAP save
  keeps the TS rule.
- **`/internal/mail-events`** checks `x-internal-secret` before reading the
  body. A bad body without the secret is 401 (TS: 422). The secret goes
  through `reloop_service::config::sanitize_internal_secret`, as the shared
  Authenticator does: an empty `RELOOP_INTERNAL_SECRET`, or the published
  default outside an explicit `NODE_ENV=development`, disables the endpoint
  (401 for every caller). TS accepted the default in production.
- **Sends through the mail service.** When the call falls back to the
  internal secret (no `x-api-key` / cookie: `Authorization: Bearer rl_...`,
  OAuth, and every scheduled or undo-window send from the cron), the
  caller's API key id is sent as `x-reloop-api-key-id` (from `ctx.apiKeyId`,
  or the queued `payload.apiKeyId`), so the mail service checks the key's
  sender scope on the final From. Immediate sends also pass the caller's
  user id as `x-user-id` instead of `"system"`. TS sent neither, so a
  scoped key could send as another verified address (for example via a
  mailbox `displayName` holding `<...>`), and Bearer/OAuth sends of every
  organization shared the `system` rate-limit bucket.
- **Webhook proxy path parameters** are percent-encoded
  (`encodeURIComponent`) before they go into the webhook service URL, so
  `..%2F`, `%3F` and `%23` in an id cannot reach another path under
  `BASE_URL`. TS put the decoded value in the URL as is.
- **AI (OpenRouter).** The client has connect, first-byte, idle and total
  deadlines. It caps upstream bytes, SSE line size and output size, and
  does not follow redirects. Upstream error bodies are never logged.
- **Timeouts.** Calls to the mail service time out after 300 s and webhook
  proxy calls after 10 s. TS `fetch` had no timeout.
- **Logs.** Info and error logs name ids, not email addresses or
  recipients; addresses are logged at debug only.

**Crashes (500s) that now have a defined result:**

- If html-to-text fails (past mailparser's depth limit), the text becomes
  `Invalid HTML content` and the HTML part is dropped, which is
  mailparser's own fallback. In TS the parse rejected and the request was
  a 500.
- A missing or unparseable Dovecot `date.received` falls back to the
  `Date` header, then to the Unix epoch. TS kept an Invalid Date, which
  later crashed `toISOString()`.
- A non-numeric doveadm `uid` or `size.virtual` becomes 0 (JS kept `NaN`).
- Legacy `inbound_email` / `email_log` rows whose `to_emails` /
  `cc_emails` is not an array (or holds non-strings) are treated as empty
  or skipped. TS threw a TypeError.
- In the reply prompt, an unparseable `messageAt` is used as the raw string
  and sorts as time 0. TS threw a RangeError. The mail store's own
  timestamps never trigger this.
- An `eml_` attachment whose stored path is not a valid `Location` header
  value is an explicit 500. TS's `new Response` threw.
- `limit` / `offset` on `GET /v1/messages` and `GET /v1/threads` are
  truncated like `ToIntegerOrInfinity` and clamped to ±(2^53−1), so
  `offset + limit` cannot overflow (e.g. `offset=1e19&limit=-1e300` on
  threads). The slice result is the same as in JS.

**Parsing differences:**

- **Request bodies are JSON only.** Elysia also accepted
  `application/x-www-form-urlencoded` and `multipart/form-data` for these
  schemas. The webhook proxy forwards JSON, `text/*` and form-urlencoded
  bodies as Elysia parsed them; a multipart or unknown content type is not
  forwarded.
- **Status precedence.** Auth runs before the body is parsed, so a request
  that is both unauthenticated and invalid gets 401 (Elysia validated the
  body first). Validation errors (422) keep the status, `code` and field
  paths (`/limit`, `/ids`, `/name`, …) and the `why` names the same source
  (`body`, `query`, or `property` with path `/` for a `t.Numeric` value that
  decodes but is not finite or over its maximum). A required property
  missing before the first bad field is listed first, as TypeBox orders
  them. The message text follows TypeBox but is not identical, and TypeBox
  can list more errors than serde finds (a union field reported twice, or
  every failing property of a body) (RUST.md: the wording is not part of
  the contract). A request with no body at all is 422 at `/`, as in
  Elysia. Malformed JSON is 400.
- **Date parsing.** `new Date(value)` covers RFC 3339 / ISO 8601 (with or
  without an offset; no zone means UTC), a bare date (UTC midnight) and
  RFC 2822. This applies to `scheduledAt` and to message `Date` headers.
  Other formats V8 accepts (e.g. `Dec 16 2026`) are a 400
  `Invalid scheduledAt` for sends. For headers they become "now", which is
  mailparser's rule for dates it cannot parse.
- **Link detection** in text-to-HTML (linkify-it in TS) only finds
  http/https links. This only matters for the forward-attachments HTML
  check, because the content view turns text links off.
- **Lone surrogates.** Rust strings cannot hold a lone UTF-16 surrogate.
  Where a JS `slice` cuts a surrogate pair in half, the cut half becomes
  U+FFFD. This affects AI subjects (80/100 units), excerpts, the 500-unit
  error texts, the 64-unit selected folder echoed by
  `PUT /v1/mailboxes/selected` and the AI fallback's 5-unit chunks; the
  last already matched, because TextEncoder also wrote U+FFFD.
- If the mail service's 2xx response does not fit `sendEmailResponse`, the
  route answers 422 `Invalid request` ("The response did not match the
  schema for this endpoint."), approximating Elysia's response validation.

**Behaviour:**

- **Sent list for restricted keys.** The sender filter is built from
  `reloop_service::scope::SenderScope`. It drops scope entries whose exact
  address is not on that entry's own domain, which the TS
  `senderScopeCondition` still matched. The filter is therefore stricter,
  and agrees with `assert_address_allowed`.
- **NATS publish after create/delete mailbox.** A failure is a 500. TS threw
  only when the bus was not connected; the Rust bus also reports a failed
  lazy connect or a timeout.
- **OpenAPI.** `/v1/ws` is not in the document (TS listed it under the
  invalid method `ws`). Operations without a TS description use their
  summary as the description (AGENTS.md).

**Kept on purpose** (TS behaviour that looks wrong, ported as is):

- The webhook proxy appends `new URL(request.url).search`, which already
  starts with `?`, after another `?`. `GET /v1/webhooks?limit=10` therefore
  calls `/api/webhook/v1/webhooks??limit=10`, and the webhook service sees
  `?limit`. The fix is one line in `proxy::proxy_url`.
- `webhook_id` / `delivery_id` are URL-decoded and placed in the upstream
  path unchanged. This only reaches other `${BASE_URL}/api/*` paths with
  the caller's own credentials.
- The webhook proxy forwards only `x-api-key` and `cookie`. OAuth bearer and
  internal-secret callers pass the auth check, then get 401
  `Authentication required` from the proxy.
- WebSocket `subscribe_mailbox` / `unsubscribe_mailbox` are acknowledged
  (`mailbox_subscribed` / `mailbox_unsubscribed`) and change nothing. In TS,
  Elysia gave the `message` handler a new socket wrapper, so its
  `getOrCreateClient` made a fresh client outside the rooms and without the
  key's scope: the scope check passed for any mailbox and subscriptions never
  filtered broadcasts. Delivery is still limited to the mailboxes a
  restricted key may see, fixed at connect. `rooms.rs` keeps the
  subscription filter for parity with `inbox.rooms.ts`.
- `PATCH` on a label, note or draft with none of its fields is a 500
  (drizzle's `No values to set`), after the 404 and scope checks.
- While both services run, both run the `pending-outbound` cron.
  `FOR UPDATE SKIP LOCKED` keeps a row from being claimed twice, as with
  several Bun replicas.

**Not ported:**

- `utils/audit-log.ts` (`auditLogHook`): no route attached it. Its IP test
  is covered by `reloop_service`'s client-IP tests.
- `plainTextToHtml` / `escapeHtml` (`ai.controllers.ts`) and
  `AuthErrors` / `InboxErrors.mailboxNotFound` / `databaseError`
  (`lib/errors.ts`): exported but never called.
- `scripts/import-to-dovecot.ts`: a one-off migration script, not part of
  the service.

## Compared with the TypeScript service

Before cutover both ran side by side against the local stack with Dovecot
(674 requests over every endpoint, the WebSocket and the Dovecot hook; 633
identical). The rest are the differences listed above: validation message
wording, the version on the banner, and the WebSocket and webhook-proxy
security changes. `scripts/import-to-dovecot.ts` (the one-time import into
Dovecot) was removed with the TypeScript sources; it is in git history.
