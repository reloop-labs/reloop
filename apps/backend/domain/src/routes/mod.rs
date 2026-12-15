//! HTTP handlers, one file per endpoint, grouped by area. The route table
//! and OpenAPI document are in `app.rs`. Each group folder owns its
//! handlers, its `db.rs` (SQL), its `models.rs` (bodies, with `ToSchema`)
//! and its own helpers.
//!
//! | Folder | Area | TypeScript original |
//! | --- | --- | --- |
//! | `domains/` | Domain CRUD, nameservers | `routes/domain/{create,list,get,update,delete}-domain`, `get-domain-nameserver`, `lib/domain-quota.ts`, `utils/domain-feature-update.ts` |
//! | `verify/` | DNS verification, forward DNS | `routes/domain/verify-dns` |
//! | `domain_connect/` | Domain Connect discover / apply URL / callback | `routes/domain-connect`, `utils/domain-connect-*` |
//! | `caddy/` | Caddy on-demand TLS ask | `routes/caddy` |
//! | `smtp_providers/` | Bring-your-own SMTP relays, `/smtp-relay` | `routes/smtp-provider`, `routes/kumomta/smtp-relay`, `lib/{smtp-provider,relay-domain}.ts` |
//! | `mta/` | KumoMTA / Dovecot internal endpoints | `routes/kumomta/*` except `smtp-relay` |
//! | `sending_ips/` | Dedicated sending IPs, egress for `/dkim-key` | `routes/domain/list-sending-ips`, `@reloop/db` sending-ip / ip-warmup / mailbox-provider |

pub mod caddy;
pub mod domain_connect;
pub mod domains;
pub mod landing;
pub mod mta;
pub mod sending_ips;
pub mod smtp_providers;
pub mod verify;
