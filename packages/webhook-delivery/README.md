# `@reloop/webhook-delivery`

Pure helpers for Reloop outbound webhooks:

- Canonical envelope `{ id, type, created_at, data }`
- HMAC-SHA256 signing (`Reloop-Signature`)
- SSRF-safe HTTP client (`requestPinned`, `postWebhook`): DNS pinned to a validated IP, overall timeout, response size cap, ports 80/443 only, redirects never followed
- Fixed retry schedule (7 attempts)

Used by `be-workflow` (dispatcher + worker) and `be-webhook` (manual replay enqueue).

## SSRF guard

`resolvePublicTarget` / `classifyIP` parse every address into bytes, so IPv4-mapped (`::ffff:7f00:1`), NAT64 (`64:ff9b::/96`), 6to4, Teredo, IPv4-compatible and numeric IPv4 shorthands (`2130706433`, `0x7f.1`) are judged by the address they actually reach. IPv6 is allow-listed to global unicast (`2000::/3`).

Protection is **on in every environment**. For local development only, set

```bash
SSRF_ALLOW_PRIVATE=true
```

to allow loopback/RFC 1918/unique-local targets, plain `http` and any port (e.g. a webhook receiver on `http://localhost:3000`). The flag is ignored when `NODE_ENV=production`, and metadata/link-local/multicast/reserved ranges stay blocked regardless. `postWebhook` ignores its deprecated `allowHttp`/`allowPrivate` arguments; this env flag is the only switch.

Callers that follow redirects must call `requestPinned` again for each hop so every hop is re-validated.
