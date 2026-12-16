# Mail Service

`be-mail`, in Rust since 2.0.0 (the TypeScript service it replaced is in
git history). It serves the send API
(single, batch, resend), its guards, quota and KumoMTA injection, and
open/click tracking.

Serves `/api/mail` on `PORT` (8015). Paths, status codes, JSON fields and
key order, error bodies (`message`, `why`, `fix`, `link`), env vars and
defaults, Redis keys, NATS subjects and payloads, and OpenAPI operationIds,
summaries, descriptions and schemas are unchanged from the TS service. See
[`apps/backend/RUST.md`](../RUST.md).

```bash
bun run --filter=be-mail dev   # or: cargo run -p be-mail
cargo test -p be-mail -p reloop-send   # no local stack needed
bun apps/backend/mail/scripts/export-code-samples.ts [--check]  # assets/code-samples.json
```

## Endpoints

| Method | Path | Auth | Handler |
| --- | --- | --- | --- |
| POST | `/v1/send` | `MailAuth` (`auth`), send rate limit, audited `sent` | `routes/send/send_email.rs` |
| POST | `/v1/send/batch` | `MailAuth`, send rate limit (cost = emails), audited `batch_sent` | `routes/send/send_batch.rs` |
| POST | `/v1/resend/{id}` | `MailAuth`, send rate limit, audited `sent` | `routes/send/resend.rs` |
| POST | `/v1/admin/resend/{id}` | `AuthAdmin` (hidden, not rate limited or audited) | `routes/send/admin_resend.rs` |
| GET | `/v1/track/open/{token}` | public (hidden) | `routes/track/open.rs` |
| GET | `/v1/track/click/{token}` | public (hidden) | `routes/track/click.rs` |

Plus `/`, `/agent-card.json` and `/health` (`routes/landing.rs`), and
`/openapi` / `/openapi/json`.

`MailAuth` is the TS `auth` macro: API key, then the internal secret, then
session, then OAuth; an organization is required (bare
`{"message":"Authentication required"}` 401). Internal calls may name the
API key they act for in `x-reloop-api-key-id`; its address scope then
applies (403 when the key is not the organization's or not usable).

`Idempotency-Key` on POSTs goes through the shared `idem:*` plugin, except
`/v1/send` and `/v1/send/batch`, which keep their own DB-backed handling
(`email_log.idempotency_key`; a batch uses `<key>:<index>` per email; a
replay answers `idempotent-replayed: true`).

## Redis, NATS, outbound calls

| What | Keys / subjects |
| --- | --- |
| Send rate limit (`guards/rate_limit.rs`) | `rl:send:ip:<ip>`, `rl:send:org:<org>`, `rl:send:org-day:<org>`, `rl:send:global`, `rl:send:user:<user>` (fixed windows, `RATE_LIMIT_*`); `ratelimit-*`, `x-ratelimit-*`, `x-reloop-daily-quota`, `x-reloop-monthly-quota` headers, also on the 429 |
| Duplicate guard (`guards/duplicate.rs`) | `dup:send:org:<org>:fp:<sha256>` (10 min), `dup:send:org:<org>:rcpt:<sha256>` (>3 per 60 s) |
| Published | `email.sent`, `email.scheduled` (step 7), `email.failed` (step 6), `email.opened`, `email.clicked` (tracking), `abuse.suspected` (spam scan), `log.created` (audit) |
| Subscribed | none (the TS loader had no subscribers either) |
| KumoMTA | `KUMOMTA_HTTP_URL` inject API (`compose/kumomta.rs`) |
| Upload service | `${BASE_URL}/api/upload` for stored attachments (`compose/attachments.rs`); public attachment URLs and RDAP go through `PinnedClient` |
| Rspamd | `KUMOMTA_RSPAMD_URL`, 1.5 s, fail open (`reloop_send::spam_check`) |
| Link reputation | Spamhaus DBL over DNS (`DNSBL_RESOLVERS`, `SPAMHAUS_DQS_KEY`; 1 s per query, 1.2 s total) and Google Safe Browsing v4 (only with `GOOGLE_SAFE_BROWSING_KEY`; 1.5 s; URLs sent as `scheme://host/path`, no query; the v4 Lookup API is for non-commercial use, so production needs Web Risk or a Google agreement, and Google becomes a subprocessor), in parallel with Rspamd, fail open, cached in-process for 10 min (failures 1 min), each source skipped for 30-60 s after a timeout or error; `LINK_REPUTATION_DISABLED=true` turns both off (`reloop_send::link_reputation`) |
| Dovecot | `DOVEADM_URL` / IMAP for the sender's Sent-folder copy (`compose/sent_folder.rs`, `reloop_mailstore`) |

No crons, BullMQ queues or workers: the TS service had none.

## Phishing and scam blocking (2.1.0)

The spam scan (`check_outbound_spam`, before DNS verification, logging or KumoMTA) adds phishing checks from `reloop_send::phishing` and `reloop_send::link_reputation`: credential-harvest forms, link text naming one domain while pointing at another, brand look-alike link and From domains, brand display names, lure phrases, and off-site links listed on Spamhaus DBL or Google Safe Browsing. Links to the sender's own registrable domain never count, and words like "login" in a URL are not a signal, so password resets, invoices and magic links stay clean. A high verdict is a 403 `Message rejected`. Every flagged send publishes `abuse.suspected` with `source: "api"`, `urls` (at most 50), `bodyExcerpt` (text, at most 2,000 characters), `strongEvidence` and `evidence` codes (`reloop_send::abuse_event`); `be-admin` stores them and restricts the organization on strong evidence or repeated phishing blocks (`phish_high` evidence). A DBL phish / malware / botnet or Safe Browsing malware / social-engineering link blocks the send, and is strong evidence only next to a sender-controlled signal (credential form, off-site form, look-alike From, brand display name): a listed link alone can be user content the customer's app echoes into its notifications. DBL spam listings and other Safe Browsing threats block but are never strong. A restricted organization is `suspended`, so the existing organization-status gate refuses its sends with 403 `Organization suspended`. The display-name brand check and the shortener / `BLOCKED_DOMAINS` check moved to `reloop_send::content_guard` (shared with SMTP) unchanged.

## Layout

| Area | Files |
| --- | --- |
| Boot, routes, OpenAPI | `main.rs`, `app.rs`, `routes/send/openapi.json` (the TS schemas, merged by operationId) |
| State, env, errors, bodies | `state.rs`, `config.rs`, `errors.rs`, `models.rs` |
| Auth, audit | `auth.rs` (`MailAuth`, delegated key), `audit.rs` (`log.created`) |
| Send pipeline | `pipeline/controller.rs` (`sendEmailController`, every step in the TS order), `pipeline/batch.rs`, `pipeline/resend.rs`, `pipeline/mirror.rs` (Elysia's body normalization, run before validation), `pipeline/validate.rs` (the TypeBox rules → 422) |
| Guards (before any write) | `guards/`: outbound content guard, duplicate guard, send rate limit, steps 1, 1b, 2, 2b |
| Gates | `gates/`: credits, reputation pause, live DNS (step 3), domain-age daily cap |
| Compose and send | `compose/`: size gate, log row (4), template (5), attachments, MIME (a port of nodemailer 6.9.7's composer), KumoMTA inject (6), Sent copy, finalize (7) |
| Tracking | `tracking/` (tokens, link rewriting 5b/5c, engagement context, ua-parser-js tables), `routes/track/`, `spam/` |
| Shared helpers | `addressparser.rs` (nodemailer's), `js.rs` (JS `trim`, `\s`, UTF-16 `length`/`slice`, `toISOString`) |

Logic the domain service's SMTP log-incoming shares (credits reservation,
sender gate, spam check, DNS verification, domain-age cap, RDAP,
html-to-text, template variables) lives in `crates/reloop-send`.

The Docker image adds the DB-IP Lite GeoIP database (`GEOIP_EDITION`,
`GEOIP_DB_PATH=/app/geoip/dbip.mmdb`), as the TS image did.

## Compared with the TypeScript service

Before cutover both ran side by side against the local stack (312 cases:
241 HTTP requests with their NATS events, KumoMTA inject requests, table
rows and Redis keys, plus 71 delivered messages; 271 identical, all 71
messages identical). The rest are the differences listed in this README:
validation wording, auth before the body, and HEAD on the open pixel.

## Changes from the TypeScript service

Fixes (crashes and security), all minimal:

- **Deep address groups.** nodemailer's addressparser recursed once per
  nested group (`a:a:a:...`); JS threw a `RangeError` (500), Rust would
  overflow the stack. Groups deeper than 50 levels (nodemailer 8's limit)
  have an empty member list; `from` is still rejected with the same 400.
- **MIME line splitting.** `splitMimeEncodedString` looped forever when it
  could not make progress; it now takes the rest of the string
  (unreachable with the line lengths used).
- **Empty internal user id.** An internal call without `x-user-id` is sent
  without a user (TS wrote `""` to `email_log.user_id`, a foreign-key 500).
- **RDAP lookups** go through `PinnedClient`: servers on private addresses
  or ports other than 80/443 are refused, redirects (up to 20) are checked
  per hop, bodies are capped at 10 MiB. Deadlines are the TS ones (4 s per
  endpoint, 8 s for the IANA bootstrap).
- **Personal data in logs** (RUST.md): suppressed addresses, the send
  request's from/to, and KumoMTA recipients, from and subject are logged at
  `debug`; the `warn`/`info`/`error` lines keep counts and ids.
- **TLS for outbound calls** is skipped only with an explicit
  `NODE_ENV=development` (`reloop_service::http`, as in every port); the TS
  set `NODE_TLS_REJECT_UNAUTHORIZED=0` whenever `NODE_ENV` was not
  `production`, including when it was unset.
- **`TRACKING_SECRET` in production.** With `NODE_ENV=production` and
  `TRACKING_SECRET` unset (or the public default
  `reloop_tracking_secret_default_123`) the service logs an error at
  startup (it still starts, like the TS, so sends never stop); with the
  default anyone can sign click tokens (an open redirect on the link
  domain) and forge opens/clicks, so set it. `PREFERENCES_SECRET` already falls back
  to mailto unsubscribe links in production with its default
  (`canSignTokens`), and the mail service never verifies those tokens.
- **Tracking signatures** are compared in constant time (TS: `!==`). The
  token format (16 hex characters) is unchanged.
- **Click-tracking logs** carry the destination URL without its query and
  fragment, and only the length of a rejected token (TS logged both in
  full; reset/login/invite links carry secrets there). The full URL is
  still stored in `email_event.metadata`.
- **Sent copy** goes only to a mailbox of the sending organization
  (`mailbox.organization_id`); the TS looked the address up across every
  organization, and domains are not unique in the database.
- **Dovecot IMAP TLS** for the Sent copy is skipped only with an explicit
  `NODE_ENV=development` (TS: whenever not `production`).
- **`/health`** answers from a 5 s cache shared by concurrent callers and
  names only the dependency that is down (the TS returned the raw error).
  It, the landing banner and the agent card report the build version.

Behaviour that differs because of the runtime:

- **Auth before the body** (RUST.md). An unauthenticated request with an
  invalid body answers 401 (TS: 422). Its `log.created` entry has no
  `requestBody`. Requests refused by auth, and bodies that fail to parse or
  validate, are still audited without an organization, user or actor id, as
  the TS hook did.
- **Validation wording.** 422s are `ApiError::validation` with JSON-pointer
  paths (not TypeBox's text); malformed JSON is the shared 400
  `malformed_body`. Bodies are parsed as Elysia 1.4 did (the parser is
  chosen by the content type's 13th character; nothing is parsed without a
  content type or with an empty body) and normalized by its exact mirror
  before validation (`pipeline/mirror.rs`). `multipart/form-data` (listed
  in the copied OpenAPI document) is not parsed and answers 422; its audit
  entry has no `requestBody` (TS: the mirrored form fields).
- **`scheduled_at`.** Validation models Elysia's `date-time` format plus
  JavaScriptCore's `new Date` (expected results recorded in Bun). Step 7
  reads RFC 3339 / ISO 8601 (a date-time without offset as UTC, the
  server's zone). Shapes the validator accepts but step 7 cannot read
  (`05/08/2026`, `2026-12-31 10:30 PM`, `Date#toString` output,
  `T24:00`) are sent as not scheduled (`status: "sent"`), where TS used
  `Date.parse`.
- **UTF-16.** Rust strings cannot hold lone surrogates: a character cut in
  half by the 500-unit idempotency-key limit is dropped (JS kept half);
  nodemailer's B-encoding split is reproduced, including U+FFFD for split
  pairs.
- **Random ids.** `msg_<ms>_<random>` uses up to 12 random base-36 digits
  (`Math.random().toString(36)`); new `organization_credits` ids
  (`ocr_...`) have cuid2's shape from a local generator, since
  `reloop-send` has no `cuid2` dependency.
- **Transport errors** keep Bun's wording where it reaches `why`
  (`The operation timed out.`, `Unable to connect. Is the computer able to
  access the url?`, `UnexpectedRedirect fetching "<url>"...`, `Failed to
  parse JSON`). A reqwest connect error that is not a timeout counts as
  definitely not sent (TS used Bun's error codes). Unexpected KumoMTA JSON
  (`null`, non-array `failed_recipients`) is an internal error that still
  counts as a definite failure, as the TS TypeErrors did.
- **Click redirects** to a URL with ASCII control characters other than tab
  answer 500 (Bun's `Response.redirect` accepted them; a newline was
  already a 500).
- **ua-parser-js** 2.0.9 is ported only for what engagement reads (browser
  name, OS name, device type), with lookaround/backreference patterns
  emulated; JS `\s` inside those patterns is ASCII-only. Rare user agents
  could classify differently.
- **Date parsing for RDAP `eventDate`** covers RFC 3339, ISO without an
  offset (UTC), a bare date and RFC 2822; other shapes Bun accepts count as
  an invalid date (that endpoint is an error, as in TS).
- **html-to-text** deeper than 10,000 nested elements is a generic 500, as
  the JS stack overflow was.
- **HEAD requests.** Elysia ran the GET handler for a HEAD request (a
  tracked open is recorded) and then failed building the response: 500
  with an empty `text/html` body. axum answers HEAD like GET without the
  body (the pixel's 200, the click's 302); the side effects are the same.
- **Error bodies and secure headers** come from the shared
  `reloop-service`: error JSON lists `code` first (TS: `message, why, fix,
  link, code`, or `..., code, link` for a 404), and error responses also
  carry `x-content-type-options`, `x-frame-options`, `referrer-policy`,
  `content-security-policy` and `permissions-policy`, which the TS plugin
  set only on successful responses.
- **OpenAPI.** The TS `parameters`, `requestBody` and `responses` are
  served verbatim except where utoipa's model cannot hold them: `const`
  becomes a one-value `enum`, `patternProperties` becomes
  `additionalProperties` (+ `propertyNames`), TypeBox's `error` strings are
  dropped. The document is OpenAPI 3.1.0 with a `tags` list, like the other
  Rust services. No `Server-Timing` header (`@elysiajs/server-timing`).

Timing and internals only (same results):

- The rate limiter reads both quota rows up front, concurrently.
- A batch loads the API key's scope once, not once per email.
- After a live DNS check, the domain and DNS-record updates run one after
  the other (TS: `Promise.all`).
- Suppressions are looked up with `lower(email) = ANY($1)`.
- When a send fails, attachment fetches still running are cancelled.
- Batch emails that fail with an internal error are logged at `error`
  before being reported as a 500 item (TS discarded the cause).
- The GeoIP database is opened once at startup (TS: on the first lookup);
  an unreadable one is logged and locations stay empty.

Kept on purpose, although they look wrong (fix in both or neither):

- `POST /v1/admin/resend/{id}` writes no `log.created` entry (TS has no
  audit hook on it); the new log row keeps the original email's user.
- The send audit entry carries the whole request body (html, text,
  recipients, inline attachment content). Bodies above NATS's
  `max_payload` fail to publish and the entry is lost, as in TS.

- The `log.created` entry of a failed request has `metadata: {}` (a 401:
  `{ error: "[object Object]" }`, the macro's status object stringified),
  and `ip_address` only from the proxy header (absent on a direct
  connection): Elysia's `afterResponse` gave the TS hook neither the thrown
  error nor `server`, whatever the hook's code says. A 429 keeps its
  `message`.
- Two sends with one idempotency key at the same moment: the loser of the
  insert race is a 500 (credits refunded), not a replay of the winner.
  drizzle 0.44 wraps database errors (no `code`; the message lists the
  inserted values), so the TS race branch ran only when a value contained
  "duplicate key"; `compose/log.rs` keeps exactly that condition.
- Template variables: keys outside the variable key pattern (reserved
  names, `bad-key`, names over 50 characters) are not validated and are
  used, as TypeBox `patternProperties` allowed. A `template.variables`
  column holding a JSON string is parsed again, as drizzle did.
- `BLOCKED_MIME_TYPES` has three mixed-case entries that never match the
  lowercased MIME type; the `.docm` / `.xlsm` / `.pptm` extension check
  still catches those files.
- The cross-org suppression mirror's upsert does not set `status` on an
  existing contact.
- Inline string attachment `content` (documented as base64) is not decoded
  before sending, and the per-file check measures the encoded length.
- An attachment fetch failure's `why` includes the internal upload-service
  URL, as Bun's error did.
- `KumomtaClient.testConnection` / `getConfig`, `signTrackingUrl` and the
  error helpers the TS never threw (`AuthErrors.*`, `emailNotFound`,
  `attachmentNotFound`, `invalidTrackingUrl`,
  `undeliverableRecipientDomain`) are not ported: nothing called them.
