use soroban_sdk::{contracttype, panic_with_error, Address, Env};

use crate::error::DepositManagerError;

#[contracttype]
pub enum DataKey {
    Asset,
    Share,
    Custodian,
    AccessManager,
}

pub fn asset(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Asset)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn access_manager(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::AccessManager)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn share(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Share)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn custodian(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Custodian)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn set_custodian(e: &Env, new_custodian: &Address) {
    e.storage()
        .instance()
        .set(&DataKey::Custodian, new_custodian);
}
