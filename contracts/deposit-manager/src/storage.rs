use soroban_sdk::{contracttype, panic_with_error, Address, Env};

use crate::error::DepositManagerError;

#[contracttype]
pub enum DataKey {
    Asset,
    Share,
    Custodian,
    MinDeposit,
    TxLimit,
    WindowLimit,
    Window,
    Shift,
    LastMintTimestamp,
    WindowCumulativeMint,
}

pub fn asset(e: &Env) -> Address {
    e.storage()
        .instance()
        .get(&DataKey::Asset)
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

pub fn min_deposit(e: &Env) -> i128 {
    e.storage()
        .instance()
        .get(&DataKey::MinDeposit)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn set_min_deposit(e: &Env, new_min_deposit: &i128) {
    e.storage()
        .instance()
        .set(&DataKey::MinDeposit, &new_min_deposit);
}

pub fn tx_limit(e: &Env) -> i128 {
    e.storage()
        .instance()
        .get(&DataKey::TxLimit)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn set_tx_limit(e: &Env, new_tx_limit: &i128) {
    e.storage().instance().set(&DataKey::TxLimit, &new_tx_limit);
}

pub fn window_limit(e: &Env) -> i128 {
    e.storage()
        .instance()
        .get(&DataKey::WindowLimit)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn set_window_limit(e: &Env, new_window_limit: &i128) {
    e.storage()
        .instance()
        .set(&DataKey::WindowLimit, &new_window_limit);
}

pub fn window(e: &Env) -> u64 {
    e.storage()
        .instance()
        .get(&DataKey::Window)
        .unwrap_or_else(|| panic_with_error!(e, DepositManagerError::NotInitialized))
}

pub fn shift(e: &Env) -> u64 {
    e.storage().instance().get(&DataKey::Shift).unwrap_or(0)
}

pub fn last_mint_timestamp(e: &Env) -> u64 {
    e.storage()
        .instance()
        .get(&DataKey::LastMintTimestamp)
        .unwrap_or(0)
}

pub fn update_last_mint_timestamp(e: &Env) {
    e.storage()
        .instance()
        .set(&DataKey::LastMintTimestamp, &e.ledger().timestamp());
}

pub fn window_cumulative_mint(e: &Env) -> i128 {
    e.storage()
        .instance()
        .get(&DataKey::WindowCumulativeMint)
        .unwrap_or(0)
}

pub fn set_window_cumulative_mint(e: &Env, new_window_cumulative_mint: &i128) {
    e.storage()
        .instance()
        .set(&DataKey::WindowCumulativeMint, &new_window_cumulative_mint);
}

pub fn current_window_cumulative_mint(e: &Env) -> i128 {
    let window = window(e);
    let shift = shift(e);

    let current_timestamp = e.ledger().timestamp();
    let current_window_index = (current_timestamp + shift) / window;
    let previous_mint_window_index = (last_mint_timestamp(e) + shift) / window;

    match current_window_index == previous_mint_window_index {
        true => window_cumulative_mint(e),
        false => 0,
    }
}
