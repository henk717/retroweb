//! Standalone harness for the RetroWeb SIP / RTP / dial-plan modules.
//!
//! The modules are compiled straight out of the main source tree with
//! `#[path]`, so the harness tests the very same files that the RetroWeb
//! binary uses. Only the modules that do not depend on the heavy RetroWeb
//! dependencies are included here; the rest are covered by the main crate's
//! own test suite.
//!
//! `#[path]` on a `mod.rs` keeps the child module lookups relative to the
//! real source directory, which is what makes `super::` references inside the
//! SIP modules resolve exactly as they do in the main crate.

#[path = "../../../src/sip/mod.rs"]
pub mod sip;

/// The dial plan, which only needs `serde`.
#[path = "../../../src/dial_plan.rs"]
pub mod dial_plan;

/// The modem DSP client, which only needs the standard library.
#[path = "../../../src/modem_dsp.rs"]
pub mod modem_dsp;
