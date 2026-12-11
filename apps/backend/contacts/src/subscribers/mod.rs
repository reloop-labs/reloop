//! Bus subscribers (`src/subscribers/*.subscriber.ts` in TS).

mod db;
pub mod kumomta;

pub use kumomta::spawn;
