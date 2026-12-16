# be-email (Rust)

The email service, ported from `apps/backend/email`. It has no business API: it is a NATS worker that renders platform mail (sign-in codes, invites, security, domain, export, startup, dedicated-IP, reputation, quota and account-restriction notices) and sends it through the Reloop mail API, an SMTP relay, or Mailpit in development. HTTP serves only `/`, `/agent-card.json` and `/health` under `/api/email`, on port 8022.

Read `src/main.rs`, then `src/subscribers/mod.rs` (events and queue groups) and `src/worker.rs` (how they are consumed). Templates and their rendering are in `src/render*` and `assets/templates/`.

## Events

| Subject | Queue group | Recipients |
| --- | --- | --- |
| `user.created`, `otp.requested`, `signin.detected` | `auth-email-worker` | payload `email` |
| `invite.created`, `organization.joined` | `org-email-worker` | payload `email` / `userEmail` |
| `api_key.created` | `api-key-email-worker` | the key's creator (database) |
| `domain.verified` | `domain-email-worker` | current owners and admins (database) |
| `dns_config.requested` | `domain-email-worker` | payload `email`, throttled |
| `contact.export_ready` | `export-email-worker` | payload `to`, if a member of the organization |
| `startup.application.approved` | `startup-email-worker` | payload `email` |
| `sending_ip.dedicated.owner_notified` | `dedicated-ip-email-worker` | payload `ownerEmail`, if a member |
| `reputation.notice` | `reputation-email-worker` | owners and admins (database) |
| `quota.warning` | `billing-email-worker` | owners and admins of `organizationId` (see `subscribers/billing.rs`) |
| `organization.restricted` | `restriction-email-worker` | owners and admins, only while the organization is restricted; message from the database |

Queue groups are the TypeScript service's, so both can run at once and NATS gives each message to one of them.

`organization.restricted` (added in 2.1.0, no TypeScript counterpart) sends "Your Reloop account is restricted" once per restriction, with the customer message stored on the organization and a link to `{BASE_URL}/dashboard/restricted`. It reads `organization.restricted_at` / `restriction_message`, so migration `0055_abuse_event_and_restriction` must be applied in production before this version is deployed.

## Environment

Same names and defaults as the TypeScript service: `PORT` (8022), `NODE_ENV`, `NATS_URL`, `BASE_URL`, `REDIS_URL`, `PG_URL`, `APP_NAME`, `RELOOP_API_KEY`, `RELOOP_SENDER_DOMAIN`, `SMTP_HOST`, `SMTP_PORT` (587), `SMTP_USER`, `SMTP_PASSWORD`, `SMTP_SECURE`, `MAILPIT_HOST`, `MAILPIT_PORT`, `EMAIL_INSECURE_SKIP_TLS_VERIFY` (development/test only), `OTEL_EXPORTER_OTLP_*`, plus the shared crate's rate-limit and proxy variables.

## Running

```bash
cargo run -p be-email
cargo test -p be-email
```

`/health` answers 503 until every subject is subscribed and while NATS is unreachable: a worker that is up but unsubscribed drops OTPs.
