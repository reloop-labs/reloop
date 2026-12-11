//! `/v1/{id}/versions*`: saved snapshots of a template. Changes run in a
//! transaction holding the template row's lock (`db::lock_template`).

pub mod create;
pub mod delete;
pub mod list;
pub mod restore;
