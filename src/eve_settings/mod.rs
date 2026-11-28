//! Settings sync between EVE characters: copy a main's settings to its
//! alts, keeping each alt's own ship and drone setup, and copy graphics
//! between launcher settings profiles. Driven from the config panel's
//! Sync tab. Ported from the `eve-copy-settings` and `eve-settings-merge`
//! scripts.
//!
//! Nothing here writes while an EVE client runs: EVE rewrites its settings
//! files when it exits.

pub mod accounts;
pub mod detect;
pub mod graphics;
pub mod layout;
pub mod marshal;
pub mod merge;
pub mod sync;

#[cfg(test)]
mod parity;
