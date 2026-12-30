# dovecot

The Reloop mail store: [Dovecot 2.4](https://doc.dovecot.org/2.4/) holds every mailbox's messages, folders, flags and Sieve rules. It is the source of truth for mail. Postgres only lists which mailboxes exist (the `mailbox` table).

## How it fits

```
sender ──SMTP 25──► inbound KumoMTA ──Rspamd──► LMTP 24 ──► Dovecot ──► /srv/vmail (mdbox)
                                                              │  ▲
     Apple Mail / Outlook / phones ◄── IMAP 993/143, Sieve ───┤  │ doveadm HTTP API (8080, internal)
                                                              │  │
                         reloop-events.lua ── POST events ──► inbox service ── API, dashboard, MCP
                                                              (webhooks, automations, credits via NATS)
```

- **Delivery:** the inbound KumoMTA (`apps/backend/inbound`) queues each accepted message under the routing domain `mailstore.reloop.internal` and delivers it here over LMTP. The KumoMTA spool retries while Dovecot is unreachable (up to 5 days). `user+tag@` delivers to `user@`. A global Sieve script (`sieve/before.sieve`) files `X-Spam-Flag: YES` mail into Junk, then each user's own Sieve rules run.
- **Mailboxes:** the userdb reads the `mailbox` table in Postgres, every row regardless of status, so the inbox service can still read a disabled or suspended mailbox. New mail for those is refused by the inbound recipient check, and logins by `/v1/imap-auth`. Folders are created on first use.
- **Login (mail apps):** the username is the mailbox address and the password is a Reloop **API key**. `conf/reloop-auth.lua` asks the domain service (`POST /v1/imap-auth`), which requires the key to be live, to belong to the organization that owns the active mailbox, and to have it in its address scope. Successes are cached for 1 minute, so a revoked key stops working within a minute. If the domain service is down, clients get `[UNAVAILABLE]` and retry instead of asking for a new password.
- **The inbox and mail services** read and change mail through the doveadm HTTP API (`DOVEADM_API_KEY`), and save messages (Sent copies, imports) over IMAP APPEND on the internal port 1430 with the same key.
- **Events:** `conf/reloop-events.lua` (push_notification) POSTs every change (deliveries, flags, moves, deletes, folder changes) to the inbox service's `/api/inbox/internal/mail-events` with the internal secret. Deliveries become a receipt row in `inbound_email` (metadata only, no body) and the `inbox.inbound_received` bus event, which drives webhooks, automations and receive credits. Best effort: a failed POST is logged.
- **Folders:** INBOX, Sent, Drafts, Archive, Junk and Trash, with SPECIAL-USE attributes so mail apps map them automatically. Junk and Trash are emptied after 30 days.
- **Features:** IMAP4rev1 + IMAP4rev2, IDLE, CONDSTORE/QRESYNC, MOVE, UIDPLUS, SPECIAL-USE, THREAD, SORT, QUOTA, full-text search (`fts-flatcurve`), and Sieve over ManageSieve.

## Environment

| Variable | Default | |
|---|---|---|
| `IMAP_HOSTNAME` | (required) | Public host customers enter (e.g. `imap.reloop.sh`); the certificate is looked up for this name |
| `RELOOP_AUTH_URL` | (required) | Domain service base URL, e.g. `https://reloop.sh/api/domain` |
| `RELOOP_INTERNAL_SECRET` | | Sent as `x-internal-secret` |
| `PGHOST`, `PGUSER`, `PGPASSWORD`, `PGDATABASE` | (required) | Postgres, read-only access to `mailbox` is enough |
| `PG_URL` | | `postgres://user:password@host:port/db?sslmode=...`, as the other services take it; fills any unset `PG*` variable |
| `PGPORT`, `PGSSLMODE` | `5432`, `prefer` | |
| `MAIL_QUOTA` | `5G` | Storage cap per mailbox, set server-side only |
| `DOVEADM_API_KEY` | (required) | At least 32 characters. The inbox and mail services use the same key |
| `RELOOP_EVENTS_URL` | | Where mailbox events go, e.g. `https://reloop.sh/api/inbox/internal/mail-events`. Unset = no events |
| `IMAP_ALLOW_INSECURE_AUTH` | | `true` allows login without TLS. **Local development only.** |

The Postgres password stays in the environment (libpq reads it); it is never written to a config file.

### TLS certificate

`entrypoint.sh` takes the first certificate it finds for `IMAP_HOSTNAME`, re-checks every 5 minutes, and reloads Dovecot when it changes:

1. `IMAP_TLS_CERT` + `IMAP_TLS_KEY` (paths), or `IMAP_TLS_CERT_DATA` + `IMAP_TLS_KEY_DATA` (PEM)
2. `/certs/fullchain.pem` + `/certs/privkey.pem`, or `/etc/letsencrypt/live/<IMAP_HOSTNAME>/`
3. Traefik `acme.json`: `IMAP_TLS_ACME_JSON`, then `/data/coolify/proxy/acme.json`, `/traefik/acme.json` and the usual variants. Exact or wildcard name match; the latest-expiring certificate wins.
4. Caddy's certificate store: `/data/coolify/proxy/caddy/data/caddy/certificates/*/<IMAP_HOSTNAME>/`.
5. On self-host templates with `IMAP_TLS_TRUST_DIR` set, a certificate signed by a per-installation CA. Only its public CA certificate is written to the shared trust volume; the CA key stays in Dovecot state. The Rust mail and inbox services read `MAILSTORE_IMAP_CA_FILE` and continue validating the certificate chain and hostname.
6. Otherwise a self-signed certificate, with a warning in the log.

If the local CA is used, internal Sent copies and imports can still use verified TLS. External IMAP clients still require a public trusted certificate (or an explicitly trusted local CA); do not disable verification. The self-host templates automatically pick up public proxy certificates when issued. Run `bash test/selfhost-tls.sh` from this directory to test local CA creation, hostname verification, persistence and trust-volume permissions without Docker.

**On Coolify:** attach `imap.reloop.sh` as a domain on this service so the proxy (Caddy or Traefik) issues and renews its certificate, and mount `/data/coolify/proxy:/data/coolify/proxy:ro`.

## Ports and volumes

| Port | |
|---|---|
| 993 | IMAPS (public) |
| 143 | IMAP with STARTTLS (public) |
| 4190 | ManageSieve (public) |
| 24 | LMTP, **internal network only**: it has no authentication |
| 8080 | doveadm HTTP API, **internal network only**: its key can read and change every mailbox |
| 1430 | IMAPS for Reloop services, **internal network only**: the inbox and mail services APPEND Sent copies and imports here with the doveadm key (the doveadm API rejects messages over 32 KiB). The key is refused on every other port |

Volumes: `/srv/vmail` (mail, back it up) and `/var/lib/dovecot` (state, self-signed certificate). Use a Linux volume, not a macOS bind mount: Dovecot's file locking misbehaves on those.

The inbound KumoMTA finds LMTP at `MAILSTORE_LMTP_ADDR` (default `reloop-dovecot:24`).

## Running locally

`bun dev` starts it with the other services (`docker compose -f local/docker-compose.yml up --build reloop-dovecot`). Alone: `bun run be:dovecot:dev`.

- IMAP `localhost:1143` (cleartext login allowed), IMAPS `localhost:1993` (self-signed), ManageSieve `localhost:4190`, LMTP `127.0.0.1:2424`, doveadm API `127.0.0.1:2480`, internal IMAPS `127.0.0.1:1430`.
- The inbox service must listen on port 8028 (the default in `.env.dev`) to receive events.
- Log in with a mailbox address from the dashboard and an API key from the same organization.

Useful commands:

```sh
docker exec reloop-dovecot doveadm user you@domain                       # userdb lookup
docker exec reloop-dovecot doveadm mailbox status -u you@domain messages INBOX
docker exec reloop-dovecot doveadm reload                                # after config changes
```

## Moving existing mail

Mail received before Dovecot lives in Postgres (`inbound_email.raw_message`). Copy it over once, per environment:

```sh
cd apps/backend/inbox
bun run import:dovecot              # dry run: counts per mailbox
bun run import:dovecot -- --apply   # import (add --mailbox <id> for one)
```

Spam goes to Junk, archived or closed conversations to Archive, trashed ones to Trash, the rest to INBOX, with read and star state kept. Re-runs skip messages whose Message-ID is already there, and nothing fires webhooks again. Mail sent before Dovecot has no Sent copy; the Sent view still lists it from the send log.

## Testing

`test/smoke.py` runs 57 end-to-end checks over IMAP and LMTP: login, capabilities, folders, append/fetch/search, flags, copy/move/expunge, LMTP delivery with `+tag`, IDLE push, Junk routing, unknown recipients and quota. `test/fake_auth.py` stands in for `/v1/imap-auth`.

```sh
FAKE_AUTH_KEY=rl_local_smoke_key_0000000 FAKE_AUTH_EMAIL=you@domain FAKE_AUTH_PORT=8099 python3 test/fake_auth.py &
RELOOP_AUTH_URL=http://host.docker.internal:8099/api/domain docker compose -f local/docker-compose.yml up -d --build reloop-dovecot
IMAP_TEST_USER=you@domain IMAP_TEST_PASSWORD=rl_local_smoke_key_0000000 python3 test/smoke.py
```

The smoke test expects an empty mailbox. CI (`.github/workflows/be-dovecot.yml`) runs it against a stub `mailbox` table.
