use soroban_sdk::{contracttype, Address, Env};

#[contracttype]
pub enum DataKey {
    AccessManager,
    PlUsd,
    StakedPlUsd,
    LoanRegistry,
    Treasury,
}

pub fn set_access_manager(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::AccessManager, addr);
}

pub fn access_manager(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::AccessManager).unwrap()
}

pub fn set_plusd(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::PlUsd, addr);
}

pub fn plusd(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::PlUsd).unwrap()
}

pub fn set_staked_plusd(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::StakedPlUsd, addr);
}

pub fn staked_plusd(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::StakedPlUsd).unwrap()
}

pub fn set_loan_registry(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::LoanRegistry, addr);
}

pub fn loan_registry(e: &Env) -> Address {
    e.storage().instance().get(&DataKey::LoanRegistry).unwrap()
}

pub fn set_treasury(e: &Env, addr: &Address) {
    e.storage().instance().set(&DataKey::Treasury, addr);
}

/// The treasury address, or `None` before it has been set (during construction).
pub fn treasury(e: &Env) -> Option<Address> {
    e.storage().instance().get(&DataKey::Treasury)
}
