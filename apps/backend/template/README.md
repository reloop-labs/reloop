# Template Service (Rust)

The Rust port of [`apps/backend/template`](../template): email templates, their versions, test sends, thumbnails, HTML-to-image and collaborative editing, under `/api/template` on port 8019. Cargo package `be-template`, image `reloopsh/be-template`. The TypeScript service stays the deployed one until cutover; this folder is renamed over it then (see [RUST.md](../RUST.md#porting-a-service)). There is no `package.json` yet: a second `be-template` package would clash with the TS one in the Bun workspace. Add it at cutover.

- Docs: https://reloop.sh/docs/template
- OpenAPI: `/api/template/openapi/json`

## Layout

```
src/
├── main.rs        boot: env → telemetry → state → render/collab tasks → serve
├── state.rs       AppState (shared with render, collab and ai)
├── app.rs         route table and OpenAPI document
├── config.rs      env vars (same names and defaults as the TS service)
├── errors.rs      TemplateErrors (message + why + fix)
├── models.rs      rows, request and response bodies
├── db.rs          every SQL query of the template and version routes
├── validate.rs    bodies, queries and path ids → 422 with JSON pointers
├── slug.rs        slug rules (toTemplateSlug, isGeneratedSlugFor, ...)
├── variables.rs   {{{var}}} extraction, variable sync, fillTripleBraceVars
├── test_send.rs   POST /v1/{id}/test through the mail service
├── rate_limit.rs  fixed-window limits on metered work (template:rl:*)
├── doc_copy.rs    copies the Yjs document on duplicate
├── audit.rs       `log.created` entries, content and HTML removed
├── health.rs      cached /health
├── routes/        one file per endpoint (template/, landing.rs, ai/)
├── render/        Chromium renderer, thumbnails, /v1/html-to-image
├── collab/        y-websocket server on yrs (/collab/{templateId})
└── ai/            AI generation and agent
```

## Endpoints (template and versions)

| Method | Path | Audit event |
| --- | --- | --- |
| POST | `/v1/create` | `template.created` |
| GET | `/v1/list` | |
| GET | `/v1/slug/{slug}` | |
| GET / PUT / DELETE | `/v1/{id}` | `template.updated`, `template.deleted` |
| POST | `/v1/{id}/duplicate` | `template.duplicated` |
| POST | `/v1/{id}/test` | |
| GET / POST | `/v1/{id}/versions` | `template_version.created` |
| DELETE | `/v1/{id}/versions/{versionId}` | `template_version.deleted` |
| POST | `/v1/{id}/versions/{versionId}/restore` | `template.restored` |

Paths, status codes, JSON fields (in drizzle's column order), error messages and OpenAPI operation ids (`postApiTemplateV1Create`, ...) match the TS service. POSTs honour `Idempotency-Key` (shared Redis records with the TS plugin).

## Differences from the TypeScript service

Mostly fixes from `scratch/port-plans/template.md` §5:

- **Versions.** Creating, deleting and restoring a version run in one transaction that locks the template row first. Concurrent saves get distinct version numbers and the parent's `variables` / `status` / `currentVersion` follow the last commit (§5.9). There is still no unique index on `(template_id, version)`: adding one needs a migration.
- **Test sends.** As TS since 8c323f1ba: the key scope is checked (403), the key id is forwarded to mail as `x-reloop-api-key-id`, and sends are limited per organization (`TEMPLATE_TEST_SEND_ORG_MAX`, `TEMPLATE_TEST_SEND_WINDOW_SECONDS`; 503 when Redis is down). The mail call has a 30 s timeout and its response is read up to 64 KB; an unreachable mail service no longer leaks its internal URL in `why`.
- **Validation.** `content` (5 MB of JSON), `renderedHtml` / test `html` (5 M characters), `description` / `previewText` (10,000), test `to` (320), test `variables` (200 entries, 10,000 characters each) and `variables` (500) are bounded; TS left them unbounded. Errors are 422 with JSON-pointer `errors`. `null` for an optional field is read as absent (TypeBox returned 422).
- **Pagination.** `page × limit` over 10,000 is a 422 pointing at `cursor`; non-numeric `page`/`limit` and `limit < 1` are 422s (TS returned 500).
- **Org isolation.** Updates and deletes name the organization in their `WHERE` (§5.13); version lookups name the template.
- **Audit log.** `content`, `renderedHtml` and `html` are replaced in the request body and response metadata (§5.12); secrets are redacted as everywhere.
- **Delete.** Also closes the template's collaboration sockets and deletes its Yjs document (§5.14). Thumbnails stay in S3.
- **Duplicate.** Long names are shortened so `"<name> (Copy)"` fits the column (TS returned 500). The Yjs document is copied key for key instead of decoded and re-encoded.
- **Path ids** over 255 characters or with control characters are a 422.
- **/health** is answered from a 5 s cache and also checks Redis.

## Rendering (`src/render`)

`POST /v1/html-to-image` and template thumbnails run in one headless Chromium driven over CDP (chromiumoxide), in process. It parses customer HTML, so:

- **No script, no network.** JavaScript is off (`Emulation.setScriptExecutionDisabled`). Every request the page makes is paused by the CDP `Fetch` domain and failed unless it is `data:`; DNS resolves nothing (`--host-resolver-rules`); all traffic, including per-render contexts, goes to a dead proxy (`127.0.0.1:9`, loopback not bypassed). Remote images and fonts do not render; inline them as `data:` URLs. Tests prove a page asking for `http://169.254.169.254/...`, a local server and two dozen other ways out opens no connection.
- **A fresh browser context per render**, disposed afterwards (also on timeout or client disconnect); downloads denied.
- **Budgets.** 15 s per render, `HTML_TO_IMAGE_CONCURRENCY` (default 2, max 16) at once with 16 queued and 503 beyond, 25 M device pixels and 8,000 CSS px of height per screenshot, 1 MB of HTML.
- **Crash recovery.** A crashed or unresponsive browser is replaced; the render that found it dead is retried once. The browser is also recycled every 500 renders.

### Sandbox and seccomp

The image runs Chromium as the non-root `reloop` user so its sandbox can start. The sandbox needs unprivileged user namespaces, which Docker's default seccomp profile blocks. Run the container with a profile that allows them (`clone`/`unshare` with `CLONE_NEWUSER`), for example Chrome's [`chrome.json`](https://github.com/jessfraz/dotfiles/blob/master/etc/docker/seccomp/chrome.json):

```bash
docker run --security-opt seccomp=chrome.json reloopsh/be-template
```

Never use `--privileged` or `seccomp=unconfined` for this. Without such a profile the service falls back to `--no-sandbox` with a warning; then a renderer exploit runs with the service's own privileges (database URL, S3 and internal secrets). Set `CHROMIUM_REQUIRE_SANDBOX=1` to fail instead of falling back (recommended once the profile is in place), or `CHROMIUM_NO_SANDBOX=1` to skip the sandboxed attempt. Also keep the container on a network that cannot reach internal services or cloud metadata, as a last line behind the controls above.

### Differences from the TypeScript renderer

- Pixel-identical to the Playwright renderer on the same Chromium for the fixtures in `src/render/fixtures` (references captured from the retired TS service), including Playwright's per-platform generic font families (`Page.setFontFamilies`), with one exception: tall pages. Playwright repeats the first ~960 CSS px as tiles (a stale surface after the viewport grows), the Rust render shows the whole page.
- `format: "webp"` returns a WebP. TS passed it to Playwright, which rejects it, so it was always a 500.
- Failure `why` is a fixed sentence (`Render exceeded 15000ms`, `Chromium could not render the HTML.`); raw Chromium errors are only logged.
- Thumbnail URLs are stored with `WHERE id AND organization_id`. Pending draft timers are bounded (10,000 templates, 64 MB of HTML).
- Production fonts change with the base image (Alpine `ttf-freefont` → Debian FreeFont, Liberation, DejaVu), so production thumbnails may differ slightly from those the Alpine TS image drew.

## Running

```bash
cargo run -p be-template                      # port 8019 (PORT=18019 next to TS)
CARGO_INCREMENTAL=0 cargo test -p be-template # some tests use the local Postgres and Redis
```
