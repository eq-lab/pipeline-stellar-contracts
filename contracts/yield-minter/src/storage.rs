use soroban_sdk::{contracttype, panic_with_error, Address, Env};

use crate::YieldMinterError;

#[contracttype]
pub enum DataKey {
    PlUsd,
    StakedPlUsd,
    LoanRegistry,
    Treasury,
}

pub fn set_plusd(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::PlUsd, addr);
}

pub fn plusd(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::PlUsd)
        .unwrap_or_else(|| panic_with_error!(e, YieldMinterError::NotInitialized))
}

pub fn set_staked_plusd(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::StakedPlUsd, addr);
}

pub fn staked_plusd(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::StakedPlUsd)
        .unwrap_or_else(|| panic_with_error!(e, YieldMinterError::NotInitialized))
}

pub fn set_loan_registry(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::LoanRegistry, addr);
}

pub fn loan_registry(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::LoanRegistry)
        .unwrap_or_else(|| panic_with_error!(e, YieldMinterError::NotInitialized))
}

pub fn set_treasury(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::Treasury, addr);
}

/// The treasury address, or `None` before it has been set (during construction).
pub fn treasury(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Treasury)
        .unwrap_or_else(|| panic_with_error!(e, YieldMinterError::NotInitialized))
}
