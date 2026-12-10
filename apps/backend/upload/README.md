# Upload Service API

[Read more about the service](https://reloop.sh/docs/setup/backend/upload)

## 🔗 Quick Links

- 📚 **Documentation**: [Developer Docs](https://reloop.sh/dev/upload-service)
- 🌐 **Production API**: [API Base](https://reloop.sh/api/upload)
- 📜 **OpenAPI Spec**: [OpenAPI](https://reloop.sh/api/upload/openapi)

## 🚀 Setup

For detailed setup and development instructions, please refer to the [Setup Guide](https://reloop.sh/docs/setup/backend/upload).

This service is written in Rust. Conventions and the porting guide: [RUST.md](../RUST.md).

```bash
bun docker:up              # Postgres, Redis, MinIO
cargo run -p be-upload     # serves http://localhost:8018/api/upload
cargo test -p be-upload
```

## 🗂️ Code layout

```
src/
├── main.rs          boot: env → telemetry → state → startup checks → serve
├── app.rs           AppState, route table, OpenAPI document
├── config.rs        env vars, size limit, allowed MIME types
├── errors.rs        this service's ApiErrors
├── models.rs        response bodies and the `upload` row
├── access.rs        who may read or delete a file
├── db.rs            SQL on the `upload` table
├── storage.rs       S3 client (upload, download, delete, bucket setup)
├── upload_key.rs    storage key parsing and filename sanitizing
└── routes/
    ├── landing.rs               GET /, /agent-card.json, /health
    └── upload/
        ├── upload_file.rs       POST   /v1/upload
        ├── get_file_content.rs  GET    /v1/files/content?path=
        └── delete_file.rs       DELETE /v1/files/{fileId}
```

**Access:** a file belongs to the organization active when it was uploaded; anyone acting for that organization (session, API key, OAuth token) can read and delete it, no one else. Files uploaded with no organization (onboarding, or before 2.0.1) stay with their uploader. Rules: `src/access.rs`. The `upload.organization_id` column comes from `packages/db/migrations/0052_upload_organization.sql`, which the service also applies at startup.

The service version lives in `Cargo.toml` and is the Docker image tag (`reloopsh/be-upload:2.0.1`); bump it in every change that ships. See [Versions and Docker tags](../RUST.md#versions-and-docker-tags).

Auth, rate limiting, security headers, error responses and logging come from the shared [`reloop-service`](../../../crates/reloop-service) crate.

---

## 🔗 Resources & Community

- 📚 **Docs**: [Documentation](https://reloop.sh/docs/setup/backend/upload)
- 🤖 **Discovery**: [Discovery Spec](https://reloop.sh/api/upload/agent-card.json)
- 📖 **OpenAPI**: [OpenAPI Spec](https://reloop.sh/api/upload/openapi)
- 🐙 **GitHub**: [Source Code](https://github.com/reloop-labs/reloop)
- 🆘 **Support**: [Get Help](https://reloop.sh/support)
- 💬 **Discord**: [Join Chat](https://discord.gg/ZBYwWKY96U)
- 🐦 **Twitter**: [Follow Us](https://x.com/reloophq)
- 🛠️ **Setup**: [Setup Guide](https://reloop.sh/docs/setup/backend/upload)
