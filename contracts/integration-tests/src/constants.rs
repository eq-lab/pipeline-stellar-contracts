//! Shared constants and default config values. Each test module owns its own
//! setup; only literals live here.

pub(crate) const DEPOSIT: i128 = 10_000_000_000;

// sPLUSD's decimals offset, as in every network config: a PLUSD unit buys
// 10^6 shares at the first deposit.
pub(crate) const VAULT_DECIMALS_OFFSET: u32 = 6;

// Deposit-manager rate-limit defaults: generous enough that happy-path flows
// never trip the limiter.
pub(crate) const MIN_DEPOSIT: i128 = DEPOSIT;
pub(crate) const TX_LIMIT: i128 = 50_000_000_000_000;
pub(crate) const WINDOW_LIMIT: i128 = 100_000_000_000_000;
pub(crate) const WINDOW: u64 = 7 * 24 * 60 * 60;
pub(crate) const SHIFT: u64 = 4 * 24 * 60 * 60;

// Non-zero execution delay used to exercise the access-manager schedule flow.
pub(crate) const EXECUTION_DELAY: u64 = 24 * 60 * 60;

pub(crate) const DAY: u64 = 24 * 60 * 60;

// Far-future voucher deadline so happy-path claims never expire.
pub(crate) const MAX_DEADLINE: u64 = u64::MAX;
