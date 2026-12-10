# Tools Service API

Public email-address validation: disposable domains, role addresses and free
consumer providers. Powers the [temp email checker](https://reloop.sh/tools/temp-email-checker).

## 🔗 Quick Links

- 📚 **Documentation**: [Setup Guide](https://reloop.sh/docs/setup/backend/tools)
- 🌐 **Production API**: [API Base](https://reloop.sh/api/tools)
- 📜 **OpenAPI Spec**: [OpenAPI](https://reloop.sh/api/tools/openapi)

## Endpoints

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/api/tools/v1/check` | Check an address or bare domain |
| `GET` | `/api/tools/v1/check?email=…` | Same, for links and `curl` |
| `POST` | `/api/tools/v1/email-health-check` | Check single email deliverability health |
| `GET` | `/api/tools/v1/email-health-check?email=…` | Same, for links and `curl` |
| `POST` | `/api/tools/v1/email-health-check/batch` | Submit async batch email health check (up to 1,000 addresses) |
| `GET` | `/api/tools/v1/email-health-check/batch/:token` | Poll batch job status and results |
| `POST` | `/api/tools/v1/spam-check` | Check email subject & copy spam score |
| `GET` | `/api/tools/v1/spam-check?subject=…&body=…` | Same, for links and `curl` |
| `POST` | `/api/tools/v1/blocklist-check` | Look up an IP or domain name on 23 public DNS blocklists |
| `GET` | `/api/tools/v1/blocklist-check?target=…` | Same, for links and `curl` |
| `POST` | `/api/tools/v1/dns-lookup` | Query DNS records (A, AAAA, MX, TXT, CNAME, NS, SOA, CAA, PTR), detect DNS provider & SPF/DMARC health |
| `GET` | `/api/tools/v1/dns-lookup?domain=…&recordType=…` | Same, for links and `curl` |
| `POST` | `/api/tools/v1/bimi-check` | Look up BIMI (`default._bimi`) and DMARC enforcement |
| `GET` | `/api/tools/v1/bimi-check?domain=…` | Same, for links and `curl` |


```bash
curl -X POST https://local.reloop.sh/api/tools/v1/check \
  -H 'content-type: application/json' \
  -d '{"email":"you@mailinator.com"}'
```

```json
{
  "input": "alex.hunter@temp-mail.org",
  "domain": "temp-mail.org",
  "verdict": "disposable",
  "isDisposable": true,
  "mxRecords": ["mx1.temp-mail.org", "mx2.temp-mail.org"],
  "confidence": 0.98,
  "riskScore": 0.94,
  "flags": ["DISPOSABLE_DOMAIN", "PUBLIC_INBOX_DETECTED"]
}
```

The response also includes the catalogue facts (`kind`, `signals`,
`disposableMatch`, role / free-provider bits) used to derive those scores.

Verdicts are `invalid`, `disposable`, `risky` (a real but shared team inbox) or
`deliverable`. Catalogue lookups live in
[`@reloop/email-validation`](../../../packages/email-validation); MX is
resolved at request time and omitted (empty array) when the input is invalid
or DNS does not answer.

## How it differs from the other services

- **Public.** No API key, no session, no `auth: true` macro — the checker takes
  no account. Abuse is handled by per-IP limiters (Redis, failing open if Redis
  is down): 60/minute for single lookups, 10/minute for the fan-out tools
  (lookalike-watch, blocklist-check, domain-reputation), 120/minute for status
  polls. On top of that, a global per-minute DNS query budget
  (`TOOLS_DNS_QUERIES_PER_MINUTE`) and a global daily cap on AI rewrites
  (`TOOLS_GEMINI_DAILY_LIMIT`, failing closed) bound what anonymous callers
  can make us do in total.
- **Open CORS.** Safe here specifically because the endpoint accepts no
  credentials and returns nothing user-specific.
- **No User-Agent requirement on `/v1/check`.** Server-side fetch clients send
  no UA by default and this endpoint is meant to be called from other people's
  applications.
- **No Postgres.** Redis holds rate-limit counters, short-lived result caches
  and the two flows below. NATS delivers inbound tester mail.
- **What is stored, and for how long.** Single-address checks are not stored.
  Results of the domain tools are cached in Redis for 1 minute to 1 hour, keyed
  by a hash of the input. **Batch email health checks keep the uploaded
  addresses and their results in Redis for 1 hour** so the job can be polled,
  behind a 128-bit token. **Deliverability tests keep the analysed report for
  24 hours**, behind a 128-bit token. Nothing is written to a database.
  Application logs record the domain or IP and the verdict — never an email
  local-part. The public pages must not claim that queries are unlogged.
- **Outbound connections** to hosts taken from user input (BIMI logos, RDAP,
  the TLS check, link probes) go through the SSRF guard (`src/lib/ssrf.ts`,
  built on `@reloop/webhook-delivery`): public addresses only, HTTPS on 443
  only, connection pinned to the checked address. DNS questions about
  user-supplied names go to public resolvers, never the container resolver.

## Dev

```bash
bun run be:tools:dev
```

Or via root `bun run dev` / `bun run backend:dev`. Serves on **8026**, proxied
at `/api/tools` (see `local/Caddyfile`).

The service loads ~210k domains into memory at boot (~60ms, ~25MB). `/health`
reports `catalogueSize` and fails if the catalogue is empty.

## Refreshing the catalogue

```bash
bun run --filter=@reloop/email-validation refresh
```

See the [package README](../../../packages/email-validation/README.md).

---

## 🔗 Resources & Community

- 📚 **Docs**: [Documentation](https://reloop.sh/docs/setup/backend/tools)
- 🤖 **Discovery**: [Discovery Spec](https://reloop.sh/api/tools/agent-card.json)
- 📖 **OpenAPI**: [OpenAPI Spec](https://reloop.sh/api/tools/openapi)
- 🐙 **GitHub**: [Source Code](https://github.com/reloop-labs/reloop)
- 🆘 **Support**: [Get Help](https://reloop.sh/support)
- 💬 **Discord**: [Join Chat](https://discord.gg/ZBYwWKY96U)
- 🐦 **Twitter**: [Follow Us](https://x.com/reloophq)
