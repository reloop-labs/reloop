//! Domain Connect (group `verify`): discover, apply URL, callback.
//!
//! TS: `routes/domain-connect/*`, `utils/domain-connect-{discovery,signer,
//! parts}.ts`. Tests to port: `test/domain-connect-{discovery,signer,
//! parts}.test.ts`.

pub mod apply_url;
pub mod callback;
pub mod db;
pub mod discover;
pub mod discovery;
pub mod models;
pub mod parts;
pub mod signer;
