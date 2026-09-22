use soroban_sdk::{contracttype, Env};

#[contracttype]
pub enum DataKey {
    NextCounter,
}

/// The `counter` the next `register_deal` call will assign. Shared across
/// every issuer — it is never scoped by `issuer`.
pub fn next_counter(e: &Env) -> u32 {
    e.storage()
        .instance()
        .get(&DataKey::NextCounter)
        .unwrap_or(0)
}

pub fn set_next_counter(e: &Env, next_counter: u32) {
    e.storage()
        .instance()
        .set(&DataKey::NextCounter, &next_counter);
}
