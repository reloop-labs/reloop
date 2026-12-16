# Domain Service

`be-domain`, in Rust since 2.0.0 (the TypeScript service it replaced, 1.2.0,
is in git history). See [`apps/backend/RUST.md`](../RUST.md).

It covers sending domains, their DNS records and verification, Domain
Connect, bring-your-own SMTP relays, dedicated sending IPs, and the internal
endpoints that KumoMTA, Dovecot and Caddy call.

Serves `/api/domain` on `PORT` (8011). These match the TS service: paths,
status codes, JSON fields and their order, error bodies (`message`, `why`,
`fix`, `link`), auth rules, audit entries, Redis keys, NATS subjects and
payloads, env var names and defaults, and OpenAPI operationIds, summaries
and descriptions.

```bash
bun run --filter=be-domain dev  # or: cargo run -p be-domain
cargo test -p be-domain    # DB tests skip (and pass) without `bun docker:up`
bun apps/backend/domain/scripts/export-assets.ts   # refresh assets/code-samples.json
```

## Endpoints

| Method | Path | Auth | Handler |
| --- | --- | --- | --- |
| POST | `/v1/create` | `Auth`, limit `create` 10/60 s, audited | `routes/domains/create.rs` |
| GET | `/v1/list` | `Auth` | `routes/domains/list.rs` |
| GET | `/v1/nameservers/{domain_id}` | `AuthSession` | `routes/domains/nameservers.rs` |
| GET | `/v1/{domain_id}` | `Auth` | `routes/domains/get.rs` |
| PATCH | `/v1/{domain_id}` | `Auth`, limit `update` 10/60 s, audited | `routes/domains/update.rs` |
| DELETE | `/v1/{domain_id}` | `Auth`, limit `delete` 10/60 s, audited | `routes/domains/delete.rs` |
| GET | `/v1/sending-ips` | `Auth` | `routes/sending_ips/list.rs` |
| GET | `/v1/smtp-providers` | `Auth` | `routes/smtp_providers/list.rs` |
| POST | `/v1/smtp-providers` | `Auth`, limit `smtp-create` 10/60 s | `routes/smtp_providers/create.rs` |
| POST | `/v1/smtp-providers/test-send` | `Auth`, limit `smtp-test-send` 5/60 s | `routes/smtp_providers/send_test.rs` |
| POST | `/v1/smtp-providers/{provider_id}/test` | `Auth`, limit `smtp-test` 5/60 s | `routes/smtp_providers/test.rs` |
| PATCH | `/v1/smtp-providers/{provider_id}` | `Auth`, limit `smtp-update` 20/60 s | `routes/smtp_providers/update.rs` |
| DELETE | `/v1/smtp-providers/{provider_id}` | `Auth` | `routes/smtp_providers/delete.rs` |
| POST | `/v1/verify/{domain_id}` | `Auth`, limit `verify` 10/60 s, audited | `routes/verify/verify_dns.rs` |
| POST | `/v1/verify/{domain_id}/forward-dns` | `AuthSession`, limit `verify` (same bucket), audited | `routes/verify/forward_dns.rs` |
| GET | `/v1/domain-connect/discover/{domain_id}` | `Auth`, limit `dc-discover` 10/60 s | `routes/domain_connect/discover.rs` |
| GET | `/v1/domain-connect/apply-url/{domain_id}` | `Auth`, limit `dc-apply` 10/60 s | `routes/domain_connect/apply_url.rs` |
| GET | `/v1/domain-connect/callback` | none (302 redirect) | `routes/domain_connect/callback.rs` |
| GET | `/v1/caddy/ask` | none, no User-Agent needed (hidden) | `routes/caddy/ask.rs` |
| POST | `/v1/verify` | `AuthKey` (hidden) | `routes/mta/verify.rs` |
| POST | `/v1/smtp-auth` | `AuthKey`, no per-IP limits (hidden) | `routes/mta/smtp_auth.rs` |
| POST | `/v1/imap-auth` | `AuthKey`, no per-IP limits (hidden) | `routes/mta/imap_auth.rs` |
| POST | `/v1/dkim-key` | `AuthKeyInternal` + internal secret (hidden) | `routes/mta/dkim_key.rs` |
| POST | `/v1/smtp-relay` | internal secret (hidden) | `routes/smtp_providers/smtp_relay.rs` |
| POST | `/v1/log-incoming` | `AuthKey`, audited as `email.sent` (hidden) | `routes/mta/log_incoming.rs` |
| POST | `/v1/store-raw` | `AuthKeyInternal` (hidden) | `routes/mta/store_raw.rs` |
| POST | `/v1/check-recipient` | internal secret, or a per-IP miss budget (hidden) | `routes/mta/check_recipient.rs` |

Also served:
- `/`, `/agent-card.json` and `/health` (`routes/landing.rs`);
- `/openapi` and `/openapi/json`.

Route limits are per organization, at
`rate-limit:mgmt:<namespace>:<organizationId>` (`route_limit.rs`). They fail
open and set `ratelimit-*` headers. The 429 body is the TS macro's own
(`message`, `why`, `fix`, `retryAfter`; no `code` or `link`).

Other Redis keys:
- `domain:dc-nonce:<uuid>` for the Domain Connect state, 600 s, used once;
- `domain:check-recipient:miss:<ip>`, a 60 s window of `CHECK_RECIPIENT_MAX_MISSES` (300).

## NATS

The service runs no subscribers, workers or crons; it only publishes.

| Subject | When | Payload |
| --- | --- | --- |
| `domain.created` / `domain.undelete` / `domain.updated` / `domain.deleted` | Domain create, undelete, update, delete, and relay-domain attach. `domain.deleted` is also sent per organization that loses the domain in an ownership transfer | `{domainId, domain, organizationId}` |
| `domain.verified` | The verify fast path marks a domain active for the first time | `{domainId, domain, organizationId}` |
| `domain.dns_reverification.requested` | Verify did not finish synchronously; the workflow worker retries | `{domainId, organizationId, domain, triggeredAt}` |
| `dns_config.requested` | Forward DNS | `{email, domain, records}` |
| `email.sent` | `log-incoming` | as the TS controller |
| `abuse.suspected` | `log-incoming` spam check | as `@reloop/db/spam-check`, plus `source: "smtp"`, `urls`, `bodyExcerpt`, `strongEvidence`, `evidence` (`reloop_send::abuse_event`, since 2.1.0) |
| `log.created` | Audit entries (create, update, delete, verify, forward-dns, log-incoming) | `auditLogHook` payload, secrets redacted |

## Layout

| Area | Files |
| --- | --- |
| Boot, routes, OpenAPI | `main.rs`, `app.rs` (route table), `state.rs` |
| Env, errors, extractors | `config.rs` (`domainConfig`), `errors.rs` (every TS error factory), `extract.rs` (JSON / query extractors, Elysia's email format) |
| Middleware ports | `audit.rs` (`auditLogHook`), `route_limit.rs` (`rateLimitPlugin`), `internal_secret.rs`, `health.rs` |
| Shared helpers | `shared/`: rows, DNS record generation, DKIM keys, domain formatter, receiving MX / tracking CNAME repair, ownership TXT, Spamhaus DBL, reserved domains, SMTP recipients |
| Domains | `routes/domains/`: CRUD, nameservers, quota (`lib/domain-quota.ts`), feature flags, raw controller values for audit (`raw.rs`, `respond.rs`) |
| Verify | `routes/verify/`: `service.rs` (`verifyDNSRecordController`, also called by domain update and SMTP-provider delete) |
| Domain Connect | `routes/domain_connect/`: discovery with SSRF guards, signer, parts |
| SMTP providers | `routes/smtp_providers/`: `provider.rs` (`lib/smtp-provider.ts`), `relay_domain.rs` (`lib/relay-domain.ts`, also used by domain update), `smtp.rs` (lettre transport) |
| MTA | `routes/mta/`: the KumoMTA / Dovecot endpoints; `mailparser/` is `simpleParser` |
| Sending IPs | `routes/sending_ips/`: list, `egress.rs` (`resolveOrgEgress` for `/dkim-key`), `warmup.rs` (`ip-warmup.ts`) |

| TypeScript | Rust |
| --- | --- |
| nodemailer (relay test, test email) | `lettre`, connecting to the vetted IP and using the host name for TLS |
| mailparser `simpleParser` | `routes/mta/mailparser` (a copy of the tools service's faithful port) |
| node:crypto `generateKeyPair` / `createSign` | `rsa` (PKCS#8 / SPKI PEM, RSA-SHA256) |
| `@reloop/dns` resolver, verify-records; tldts | `reloop_dns::{DnsResolver, verify, psl}` |
| `@reloop/webhook-delivery` | `reloop_webhook_delivery::{http, resolve, secret}` |
| `@reloop/db` send gates, `ensure-sending-domain-verified`, `domain-ownership`, `domain-age-cap`, `rdap-registry`, `mailbox-provider`, html-to-text | `reloop_send` (shared with the mail service) |
| `@reloop/db/api-key-scope` | `reloop_service::scope` |

## Changes from the TypeScript service

Fixes for crashes, 500s on bad input and security holes:

- **`GET /v1/list`.** Some `limit` / `page` values gave Postgres a
  fractional or out-of-range OFFSET, and the TS answered 500. These are now
  refused with 422: a fractional `limit`, or a `page`/`limit` pair whose
  offset is fractional or out of range. A fractional page that still gives a
  whole offset works as before.
- **`log-incoming`.** A non-integer `size` is truncated before the bigint
  column and the 413 text. Drizzle sent the fraction to Postgres, and the
  TS answered 500.
- **`check-recipient`.** On a lookup failure the 500 has `why: "The mailbox
  lookup failed."`. The TS returned the raw SQL error text to an
  unauthenticated caller; the error is now logged instead.
- **Domain Connect callback.** A redirect URL with a control character (it
  can come from the `domainId` in `state`) answers 500. Bun threw here too;
  axum would have panicked.
- **SMTP relay TLS.** Certificates are skipped only when `NODE_ENV` is
  explicitly `development` (RUST.md). The TS skipped them whenever
  `NODE_ENV` was not `production`.
- **RDAP** (registrar age in create and get, from `reloop_send`). Lookups go
  through the pinned client: public addresses only, ports 80 and 443, and
  every redirect hop checked again. The TS used a bare `fetch`.
- **forward-dns.** The destination email is logged at `debug`, not `info`
  (RUST.md: no addresses in info logs).
- **`cid:` image inlining** (mailparser `updateImageLinks`, used by
  log-incoming). The inlined HTML is capped at V8's string limit
  (`(1 << 29) - 24` UTF-16 units), counted before allocating. Past it the
  parse fails with `Invalid string length` and log-incoming falls back to the
  body fields, as the TS did when `replace` threw `RangeError`. Without the
  cap, one small message with many `cid:` references to a large image could
  allocate gigabytes and abort the process. The tools service's copy of
  this module still lacks the cap.
- **Body size.** Bodies up to 128 MiB (Bun's default `maxRequestBodySize`)
  are accepted on every route, as in the TS; axum's 2 MB default would have
  refused KumoMTA's log-incoming and store-raw calls for larger messages. A
  larger JSON body answers 413 `Payload Too Large` instead of 400.
- **`PATCH /v1/smtp-providers/{id}`.** Changing `host` to a different value
  now requires `password` in the same request (422 `Password required to
  change the SMTP host`). In the TS any org credential could point a relay
  at its own server and read the stored password through `/test`. Sending
  the unchanged host (as the dashboard does on every save) still keeps the
  stored password.

Unavoidable or framework differences:

- **Auth runs before body validation** (RUST.md). A request with bad
  credentials and a bad body gets 401; Elysia validated first and answered
  422.
- **422 text.** Validation keeps the status, `code`, `why` (`The body` /
  `The query` / `The property did not match ...`) and field paths, but the
  messages are TypeBox-like rather than word for word, and a field whose
  JSON type is wrong (or missing) is reported alone where TypeBox listed
  every failing field.
- **Body parsing** (`extract.rs`) follows Elysia's parser: chosen by the
  raw `Content-Type` (JSON, text, urlencoded; no body or an unknown type is
  `undefined`), `undefined`/`null` fail the object check at `/`, other
  non-objects are checked as an object without properties, and an optional
  body ignores what it cannot parse. Multipart bodies are read as having no
  fields (Elysia parsed their form fields).
- **Method mismatch on a static path** (e.g. `GET /v1/smtp-relay`,
  `PATCH /v1/list`, `GET /v1/create`). The TS router fell through to
  `/:domain_id` and answered 404 `Domain not found`; axum answers the
  generic 404 `Not found`.
- **Shared runtime.** Error bodies list `code` first (the shared
  `ApiError`; TS put `code` and `link` last), error responses also carry
  the secure headers, and there is no `Server-Timing` header.
- **SMTP transport** (`nodemailer` → `lettre`).
  - Timeouts: one 15 s timeout covers every step, where nodemailer had
    10 s connect, 10 s greeting and 15 s socket timeouts.
  - `verify()` also sends a NOOP. As in nodemailer, the login is skipped
    when the server does not advertise `AUTH` (with a mechanism lettre
    speaks: PLAIN, LOGIN, XOAUTH2).
  - The `error` strings stored in `lastError` and returned in `ok:false`
    responses use lettre's wording, not nodemailer's.
- **Plan limit with an unknown `plan_id`.** Rust uses the stored
  `max_smtp_providers`. The TS computed NaN, which never enforced the quota
  and listed `limit: null`. `plan_id` is a Postgres enum, so this cannot
  happen in practice.
- **Sending IPs.**
  - Counts stored with fractions are read as whole numbers.
  - A corrupted `ip_warmup` row is an error: egress falls back to the
    shared pool, and the list answers 500.
  - The list breaks ties with `osi.id`, so equal rows come back in a fixed
    order.
- **Internal secret default.** The shared `reloop_service` sanitizer drops
  the known insecure default `reloop_internal_secret_default_123` unless
  `NODE_ENV` is explicitly `development`; the TS dropped it only when
  `NODE_ENV` was `production`. With `NODE_ENV=staging` (or `test`) and the
  default secret, internal calls (`/v1/dkim-key`, `/v1/smtp-relay`,
  `/v1/check-recipient`, internal-header auth) answer 401. The shared auth
  extractors use the same sanitizer, so a domain-local copy of the TS rule
  could not make those calls work; set a real `RELOOP_INTERNAL_SECRET`
  outside development.
- **Audit of auth failures.** The audited routes (create, update, delete,
  verify, forward-dns, log-incoming) publish no `log.created` when
  authentication fails: the auth extractor refuses the request before the
  handler runs. Elysia's route-level `afterResponse` hook also ran after a
  failed auth `resolve` and published `<resource>.<action>_failed` (401/403,
  no `organization_id`). A log-incoming body that fails validation (with a
  valid key) is audited as the TS did: `email.sent_failed`, no actor id,
  organization or user.
- **log-incoming phishing checks (2.1.0).** SMTP submissions get the same
  phishing and link-reputation scan as the mail API (`reloop_send::phishing`,
  `reloop_send::link_reputation`; see the mail service README), using the
  decoded From display name (`Parsed.from_name`). The API's content guard
  (third-party brand display names, links to URL shorteners or
  `BLOCKED_DOMAINS`, `reloop_send::content_guard`), which SMTP never ran,
  runs after the size and sender gates behind `SMTP_CONTENT_GUARD`: the
  default `shadow` only logs what it would reject, `enforce` rejects.
  Rejections answer 403, which the KumoMTA policy turns into `5.7.1`. Link reputation reads `GOOGLE_SAFE_BROWSING_KEY` and
  `LINK_REPUTATION_DISABLED`, and `DNSBL_RESOLVERS` / `SPAMHAUS_DQS_KEY` for
  the DBL lookups; it fails open.
- **log-incoming.**
  - The key's address scope is loaded once per request, not once per
    sender. The result is the same.
  - The Rspamd scan uses the process-wide `reloop_service::http` client.

Kept on purpose, although they look like bugs (the port is faithful):

- `POST /v1/create` answers **200** with the controller's unnormalized
  object. The TS declared a 201 schema but never set the status. The OpenAPI
  document still says 201, as the TS spec does.
- Undelete reads the domain back by the exact input name. Re-adding a
  soft-deleted `Example.com` as `example.com` revives the row and then
  answers 500 `failedToUndelete`.
- The list's `q` filter is `ILIKE '%q%'` without escaping `%` and `_`.
- The `dc-callback` route limit is declared but never applies, because the
  route has no organization.
- `/v1/store-raw` takes any org API key (`authKeyInternal`, no internal
  secret, no address-scope check), so a key can overwrite the raw MIME of
  any email log in its organization. KumoMTA's `smtp.lua` calls it with only
  the customer's `x-api-key` for SMTP AUTH sessions, so requiring the
  internal secret here would break storing raw MIME until the policy sends
  it.
- `/v1/smtp-auth` and `/v1/imap-auth` skip the per-IP and failed-auth
  rate-limit buckets for every caller (`perIpExemptPaths`), not only
  KumoMTA and Dovecot. Limiting the exemption needs those relays to send the
  internal secret (or a peer-IP allow list) first.
- `PATCH /v1/smtp-providers/{id}` with no provider field (only `domain`,
  or `{}`) answers 500 and attaches nothing: drizzle refused the empty
  `.set()` inside the transaction.
- Audit entries copy what the TS hook saw: failures have empty
  `metadata` (a thrown error reached it as `undefined`), `ip_address` comes
  from the proxy headers only (the hook had no `server`, so no socket
  peer), update and delete record their response body, and request bodies
  are the validated ones (schema properties only, in schema order).
- The log-incoming audit entry (`email.sent`) records the request body as
  sent, including `rawMessage`, `htmlBody` and `textBody`. The same org
  members can already read those in the email log; very large entries can
  exceed NATS's max payload and are dropped, as in the TS.

## Known limits

`routes/mta/mailparser` duplicates the tools service's copy and should move
into a shared crate (for example `crates/reloop-mime`).
