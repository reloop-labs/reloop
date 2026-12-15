//! Open/click tracking.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`token`] | `lib/crypto.ts` (tracking tokens) |
//! | [`engagement`] | `lib/engagement-context.ts` (UA classification, GeoIP, raw request) |
//! | [`inject`] | `steps/step-5b-inject-tracking.ts`, `steps/step-5c-inject-custom-tracking.ts` |
//! | [`ua_parser`] | `ua-parser-js` 2.0.9 (browser/OS names, device type) |
//! | `routes::track` | `routes/track/**` (open pixel, click redirect) |
//!
//! Tests ported: `tracking-token.test.ts`, `engagement-context.test.ts`,
//! `inject-tracking.test.ts`.

pub mod engagement;
pub mod inject;
pub mod token;
pub mod ua_parser;
