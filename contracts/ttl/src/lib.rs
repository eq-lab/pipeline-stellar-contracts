#![no_std]
use soroban_sdk::{Env, IntoVal, Val};

/// Ledgers per day at Soroban's ~5s close cadence.
pub const DAY_IN_LEDGERS: u32 = 17_280;

// ---- Instance + Wasm code -------------------------------------------------
// Touched by every on-chain invocation, so a modest window is enough; the
// external bumper backstops longer idle gaps.

/// Target TTL the instance/code entry is extended to.
pub const INSTANCE_EXTEND_TO: u32 = 30 * DAY_IN_LEDGERS; // 518_400
/// Only re-bump the instance once its remaining TTL drops below this.
pub const INSTANCE_THRESHOLD: u32 = 15 * DAY_IN_LEDGERS; // 259_200

// ---- Persistent business data ---------------------------------------------
// Touched only when its owning record sees on-chain activity (sparser than a
// per-call instance bump), so each extension reaches further out.

/// Target TTL a persistent entry is extended to on access.
pub const PERSISTENT_EXTEND_TO: u32 = 90 * DAY_IN_LEDGERS; // 1_555_200
/// Only re-bump a persistent entry once its remaining TTL drops below this.
pub const PERSISTENT_THRESHOLD: u32 = 45 * DAY_IN_LEDGERS; // 777_600

/// Extends the contract instance (and its associated Wasm code) TTL. Call once
/// at the top of every state-changing entry point — the threshold guard makes
/// it a no-op until the entry is actually running low, so it is cheap to call
/// unconditionally.
pub fn extend_instance(e: &Env) {
    e.storage()
        .instance()
        .extend_ttl(INSTANCE_THRESHOLD, INSTANCE_EXTEND_TO);
}

/// Extends a persistent entry's TTL (bump-on-access). Only call this for a key
/// that exists — extending a missing entry panics. The idiomatic call site is
/// inside a storage getter, guarded by the value being present:
///
/// ```ignore
/// e.storage().persistent().get(&key)
///     .inspect(|_| ttl::extend_persistent(e, &key))
/// ```
pub fn extend_persistent<K>(e: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    e.storage()
        .persistent()
        .extend_ttl(key, PERSISTENT_THRESHOLD, PERSISTENT_EXTEND_TO);
}
