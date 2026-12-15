//! The Dovecot mail store, the Rust counterpart of `@reloop/mailstore`.
//!
//! - [`doveadm`]: the doveadm HTTP API client (`createDoveadmClient`), with
//!   saves over IMAP APPEND ([`imap_append`]).
//! - [`ids`]: public message, thread and attachment IDs (`inb_`, `thr_`,
//!   `att_`), shared by the inbox and mail services.
//!
//! The doveadm API key can act on every mailbox: callers must check that a
//! mailbox belongs to the caller's organization before passing its address,
//! and only build parameters from trusted values (never forward request
//! input as a parameter name, `allUsers`, `sourceUser` or a raw search query).

pub mod doveadm;
pub mod ids;
pub mod imap_append;

pub use doveadm::{DoveadmClient, DoveadmConfig, DoveadmError, Row};
