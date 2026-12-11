# Vendored: bullmq-official 1.5.4

- Upstream: https://github.com/taskforcesh/bullmq (`rust/`), crates.io `bullmq-official` 1.5.4, MIT. Official BullMQ Rust client; runs the same Lua scripts as Node BullMQ.
- Why vendored: every 1.5.x release pins `serde = "=1.0.229"`, a yanked version. That forced the whole workspace onto a yanked serde and broke `cargo update`.
- The only change: `Cargo.toml` `[dependencies.serde] version = "1"` instead of `"=1.0.229"`. Sources are otherwise byte-identical to the crates.io package (the published package's stray `node_modules/` and `Cargo.lock` are not copied; the crate never reads them).
- Wired in with `[patch.crates-io]` in the root `Cargo.toml`; excluded from the workspace.
- Remove this directory and the patch once upstream relaxes the pin; the Node interop test (`crates/reloop-service/tests/bullmq_interop.rs`) must still pass.
