# Tools Service (Rust, `be-tools` 2.0.0)

Rust port of [`apps/backend/tools`](../tools): public, anonymous deliverability and DNS tools under `/api/tools` (port 8026). No auth, no Postgres; Redis for limits, budgets, sessions and the result cache; NATS for the inbox tester (phase 2).

**Status: phase 0.** The skeleton, the shared helpers and every route are in place, but each tool still answers `501 Not implemented yet`. The TypeScript service stays in production until phase 3. Plan: [`scratch/port-plans/tools.md`](../../../scratch/port-plans/tools.md).

```bash
cargo run -p be-tools
cargo test -p be-tools -p reloop-dns -p email-validation  # live DNS / Redis tests skip when unreachable
```

## Layout

| File | What it holds |
| --- | --- |
| `main.rs` | boot: env → telemetry → state → background startup checks → serve |
| `app.rs` | **route table** (each route's per-IP tier and body cap), middleware stack, `ApiDoc` |
| `config.rs` | env vars (same names and defaults as TS) and `limits` (every TS constant, including `dns_cost`) |
| `state.rs` | `AppState`: `redis`, `cache` (`tools:` prefix), `dns`, `dnsbl`, `dns_budget`, `gemini_budget`, `fanout`, `batch_slots`, `http`, `bus`, `health` |
| `errors.rs` | errors shared by several tools (TS `tools.error-response.ts`, busy, 429, 413) |
| `limits.rs` | per-IP tiers: `STANDARD` 60/min, `HEAVY` 10/min, `POLL` 120/min, `INJECT` 20/min, `DELIVERABILITY_SESSION` 30/h, `EMAIL_HEALTH_BATCH` 5/h |
| `fanout.rs` | `Fanout::run`: Redis result cache, in-process request coalescing, global DNS budget |
| `jobs.rs` | `BatchSlots`: at most 3 batch jobs per process; the slot is freed when the job ends or panics |
| `middleware.rs` | open CORS, User-Agent rule with the TS exemptions, token-redacting request log, inject guard |
| `routes/landing.rs` | `/`, `/agent-card.json`, `/health` (5 s cache) |
| `routes/tools/<tool>.rs` | one module per tool: **the only file a phase-1 port edits** |

Shared crates: [`reloop-dns`](../../../crates/reloop-dns) (resolver, IP and hostname filter, name and TXT helpers, `GlobalBudget`), [`email-validation`](../../../crates/email-validation) (the `@reloop/email-validation` port, which embeds the same `data/` files), and `reloop-webhook-delivery::http::PinnedClient` for every outbound HTTP request.

## Already handled for every route

These are wired in `app.rs`. Ports don't repeat them.

- **Middleware**, outermost first: secure headers, CORS (`*`, no credentials, GET/POST/OPTIONS; preflights end here), the platform rate limit (600/min), the request log (no IPs or query strings, with tokens shown as `:token`), the User-Agent rule (same exemptions as `index.ts`), then the route's tier and body cap.
- **Per-IP tier** as a route layer. It runs before extractors, so a request over its limit is never parsed. The keys are raw (`rate-limit:<bucket>:<ip>`) and shared with TS.
- **Body caps:** 16 KB by default, 512 KB for spam-check and rewrite, 1 MB for batch, and 11 MB for inject, which `inject_guard` narrows to 1 MB for anonymous callers. An oversized body fails in `Json` with a 413.
- Trailing slashes are trimmed. Unknown routes get a JSON 404.

## Rules for every tool

1. **DNS only through `state.dns`** (public resolvers, private answers dropped, FQDN, deadline, typed `Lookup`). Never use the system resolver. `state.dnsbl.0` is only for names shaped `<subject>.<fixed DNSBL zone>` and is the only place `a_unfiltered` may be used (DNSBL return codes are `127.0.0.x`).
2. Treat `Lookup::NoData` and `Lookup::NxDomain` as "nothing here" and `Lookup::Failed(_)` as "unknown". Never report a failed lookup as clean (TS `lookupTxtResult.failed`).
3. **HTTP only through `state.http`** (`PinnedClient`): https, ports 80 and 443 only, pinned checked IPs, and a cap on both bytes and time. Never echo upstream error bodies to the caller (log them at `warn` without secrets).
4. **Validate before calling `fanout.run` or charging a budget.** Empty or invalid input is answered without DNS, cache or budget, as the TS routes did.
5. **Logs:** never log IPs, tokens, the local part of an address or full addresses (`debug` at most), the Gemini key or the DQS key. Domains and verdicts are fine.
6. JSON field names and order must match TS byte for byte: `#[serde(rename_all = "camelCase")]`, `preserve_order`, and floats formatted as TS does (`toFixed`).
7. Port the TS tests in `apps/backend/tools/test/<tool>.test.ts` to Rust, with DNS behind a small trait or fixture so tests don't need the network. Keep any live test skippable.
8. Tool-specific errors go in the tool's module (e.g. `routes/tools/auth_checker/errors.rs`), not `errors.rs`, so parallel ports don't conflict. Turn `<tool>.rs` into `<tool>/mod.rs` if you need more files, and keep the handler names that `app.rs` uses.
9. Every public handler keeps its `#[utoipa::path]` and adds its request and response schemas (`ToSchema`, mirroring `model/tools.model.ts`). GET aliases stay out of `ApiDoc`, as they had `hide: true` in TS.

## Phase-1 contracts, per module

"Cache" means `state.fanout.run(FanoutSpec { tool, ttl_seconds, dns_cost, shape }, input, || ...)`. The `tool` name and the `shape` must match TS because the Redis entries (`tools:cache:<tool>:<sha256(lower(trim(input)))[..32]>`) are shared at cutover.

| Module (handlers) | Routes | Tier / body | Input | Cache / budget | Notes |
| --- | --- | --- | --- | --- | --- |
| (a) `temp_email_checker` (`post`, `get`, `check_post`, `check_get`) | `/v1/temp-email-checker`, alias `/v1/check` | STANDARD / 16 KB | `{email}` / `?email=`, at most 400 characters (`errors::input_too_long`, `errors::empty_input`) | none | `email_validation::evaluate`, then MX via `state.dns.mx` (TS `mx-lookup.ts`: NODATA, NXDOMAIN and **NOTIMP** mean "no MX"). Disposable DNSBL `<domain>.multi.surbl.org` via `state.dnsbl.0.a_unfiltered` with an in-memory LRU (10k entries, 1 h). MX infrastructure via `is_disposable_mx_host` / `_ip`. Log the domain and verdict only, never the local part. |
| (a) `email_health_check` (`post`, `get`) | `/v1/email-health-check` | STANDARD / 16 KB | `{email}` | none | `check` plus an implicit-MX A lookup (1 s) when there is no MX. A `deliverable` verdict without MX becomes `invalid`. |
| (a) `email_health_check::batch_create` | `POST /v1/email-health-check/batch` | own: `EMAIL_HEALTH_BATCH` 5/h (checked in the handler, fails open) / 1 MB | JSON `{emails: string[≤1000, each ≤320]}`, multipart `file` (≤512 KB), or `file` as a string | `state.dns_budget.charge(n × BATCH_PER_ADDRESS)` | Order: `batch_slots.try_reserve()` (else `errors::batch_busy`), then the hourly limit, then parse (**cap at 1,000 before deduplicating**), then the budget, then write the job record `tools:email-health-check:<token>` (1 h TTL), then `slot.spawn(job)` (concurrency 3 per job). Token: 128-bit hex. |
| (a) `email_health_check::batch_poll` | `GET /v1/email-health-check/batch/{token}` | POLL | `token` (≤64) | none | 404 `Job not found`. Validate the token shape before reading Redis. |
| (b) `spam_check` (`post`, `get`) | `/v1/spam-check` | STANDARD / 512 KB | `{subject ≤1000, body ≤50000}` | none | Pure rules. Use the `regex` crate only (linear time). |
| (b) `spam_check::rewrite` | `POST /v1/spam-check/rewrite` | STANDARD / 512 KB | same | `state.gemini_budget.charge(1)` (**fails closed**, 503 through `errors::busy`) | 503 when `TOOLS_GEMINI_API_KEY` is unset. Send the key in the `x-goog-api-key` header with a 20 s timeout; use `reloop_service::http` (Gemini is a fixed public host). Any upstream failure becomes a generic **502** and is logged without its body. |
| (c) `blocklist_check` (`post`, `get`) | `/v1/blocklist-check` | HEAVY / 16 KB | `{target}` | cache `blocklist-check`, 300 s, cost `BLOCKLIST` (450), shape **Body** | About 45 zones over at most 10 IPs (SPF 5, MX 3, web 2). Use `state.dnsbl.0` for zone queries and `state.dns` for target resolution. Spamhaus DQS name `<subject>.<key>.<zone>.dq.spamhaus.net`: never log it, since it contains the key. A failed or refused query is `error`, not `not_listed`. RFC 5782 `127.255.255.x` and `127.0.0.255` are errors. |
| (d) `dns_lookup` (`post`, `get`) | `/v1/dns-lookup` | STANDARD / 16 KB | `{domain, recordType?}` | none | Use `state.dns.records(name, RecordType::CAA \| SRV)` for the raw types. A/AAAA are already filtered. PTR goes through `state.dns.ptr`. |
| (d) `auth_checker` (`post`, `get`) | `/v1/auth-checker` | STANDARD / 16 KB | `{domain ≤255, selector? ≤100}` | cache `auth-checker`, 60 s, cost 25, shape **StatusEnvelope**, input `"<domain>\|<selector>"` | DKIM: up to 12 selectors, each through `state.dns.with_deadline(1.2 s)`. Running them concurrently is allowed: the cost is charged anyway. |
| (d) `spoof_checker` (`post`, `get`) | `/v1/spoof-checker` | STANDARD | `{domain}` | cache `spoof-checker`, 60 s, cost 25, **StatusEnvelope** | Reuses the auth-checker service. |
| (d) `who_sends` (`post`, `get`) | `/v1/who-sends` | STANDARD | `{domain}` | cache `who-sends`, 60 s, cost 35, **StatusEnvelope** | Nested SPF at most 10 lookups, through `state.dns` only (TS used the system resolver). |
| (e) `bimi_check` (`post`, `get`) | `/v1/bimi-check` | STANDARD | `{domain}` | none | 404 through `errors::bimi_domain_not_found` when `state.dns.domain_exists == Some(false)`, and 503 `bimi_lookup_failed` when the TXT lookup failed. Fetch the logo and VMC with `state.http` (256 KB, 4 s, at most 2 redirects, each one re-checked as a new pinned request). Return only the status and content type, never the body. |
| (e) `domain_age` (`post`, `get`) | `/v1/domain-age` | STANDARD | `{domain}` | cache `domain-age`, 3600 s, cost 30, **StatusEnvelope** | RDAP: cache the IANA bootstrap for 24 h. Query the endpoints concurrently or with a total deadline under 8 s. Use `state.http` with a JSON body cap of 256 KB and no automatic redirects. Registrable domain: vendor a PSL snapshot equal to `tldts` 7.4.11. |
| (e) `domain_reputation` (`post`, `get`) | `/v1/domain-reputation` | HEAVY | `{domain}` | cache `domain-reputation`, 300 s, cost 80, shape **Body** | Depends on (d) and on the domain-age RDAP code: port it last. A/NS through `state.dns` (private answers are already dropped). TLS :443 only to addresses `reloop_dns::filter::is_public_ip` accepts, with a 4 s connect and handshake deadline. |
| (f) `lookalike_watch` (`post`, `get`) | `/v1/lookalike-watch` | HEAVY | `{domain}` | cache `lookalike-watch`, 3600 s, cost 260, **StatusEnvelope** | 65 permutations × NS/A/MX/TXT through `state.dns`, at most 8 in flight. IDN homoglyphs through `idna`. |
| (phase 2) `deliverability_test::create` | `POST /v1/deliverability-test` | own: `DELIVERABILITY_SESSION` 30/h | none | none | Token `test-<32 hex>` (128-bit). Store it at `tools:deliverability-test:<raw>` and `tools:deliverability-test:test-<raw>` with a 24 h TTL. Address: `TESTER_EMAIL` user`+token@`domain, else `<token>@TESTER_DOMAIN`. |
| (phase 2) `deliverability_test::poll` | `GET /v1/deliverability-test/{token}` | POLL | `token` ≤320 | none | Accept 8-hex (legacy) or 32-hex. Compare with `subtle`. Return the `expired` body, not a 404. |
| (phase 2) `deliverability_test::inject` | `POST /v1/deliverability-test/inject` | `inject_guard`: anonymous callers 20/min and 1 MB, internal callers 10 MB; the request carries `Extension<InternalCaller>` | `{rawMime}` | none | Read at most 3 `test-<32hex>` candidates from the first 64 KB of the recipient headers. Trust `X-Spam-*` only from our own hop. Link HEAD probes only through `state.http` on 80/443, and none for anonymous injection. Also subscribe to `kumomta.inbound_received` (queue `tools-deliverability-inbound`, 60 s Message-ID dedupe). |

## Cutover (phase 3)

No `package.json` here yet: `apps/backend/*` is a Bun workspace glob and CI installs with `--frozen-lockfile`, so a new one would need a `bun.lock` change. At cutover, move this service into `apps/backend/tools` (or point `apps/backend/tools/package.json`'s scripts at `cargo … -p be-tools`, as `api-key` does), update `bun.lock`, install `scratch/be-tools-rust.yml` as `.github/workflows/be-tools.yml`, and remove the TS sources.

## Environment

`PORT` (8026), `REDIS_URL`, `NATS_URL`, `BASE_URL`, `TESTER_EMAIL`, `TESTER_DOMAIN`, `NODE_ENV`, `OTEL_*`, `TOOLS_GEMINI_API_KEY`, `TOOLS_GEMINI_DAILY_LIMIT` (500), `TOOLS_DNS_QUERIES_PER_MINUTE` (20000), `SPAMHAUS_DQS_KEY`, `DNSBL_RESOLVERS`, `RELOOP_INTERNAL_SECRET`. Outside `NODE_ENV=development`, the known default internal secret is ignored, so internal callers get no exemption with it.

## Redis keys (shared with TS)

| Key | Written by |
| --- | --- |
| `rate-limit:{check,heavy,poll,inject,deliverability-session,email-health-batch}:<ip>` (raw) | `limits.rs` |
| `budget:dns:<minute>`, `budget:gemini-rewrite:<day>` (raw) | `reloop_dns::GlobalBudget` |
| `tools:cache:<tool>:<digest>` | `fanout.rs` |
| `tools:deliverability-test:<raw>`, `tools:deliverability-test:test-<raw>` | phase 2 |
| `tools:email-health-check:<token>` | batch (a) |
