//! HTML to plain text as mailparser produced it (html-to-text 9 over
//! htmlparser2 8), plus the `he` entity tables for text-to-HTML.

pub mod entities;
pub mod parser;
pub mod to_text;

pub use to_text::html_to_text;
