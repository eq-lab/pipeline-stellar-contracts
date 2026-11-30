#![cfg(test)]
//! Cross-contract integration tests for the Pipeline protocol.
//!
//! [`constants`] holds shared literals; each scenario is a self-contained module
//! with its own setup. To add one, create `src/<scenario>.rs` and declare it
//! below.

mod constants;

mod access_manager_roles;
mod default_flow;
mod full_user_flow;
mod mint_price_drift;
