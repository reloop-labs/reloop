//! Route groups. Each group module exposes `router()` (paths relative to
//! `/api/mail`) and, when it has public operations, `openapi()`; `app.rs`
//! merges them, so a group never edits `app.rs`.

pub mod landing;
pub mod send;
pub mod track;
