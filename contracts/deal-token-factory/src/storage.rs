use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::error::DealTokenFactoryError;

/// A deal's token pair.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deal {
    pub debt: Address,
    pub cargo: Address,
}

#[contracttype]
pub enum DataKey {
    LoanRegistry,
    CollateralRegistry,
    DebtIssuer,
    CargoIssuer,
    Deal(u32),
}

fn get_instance(e: &Env, key: &DataKey) -> Address {
    e.storage().instance().get(key).unwrap()
}

pub fn loan_registry(e: &Env) -> Address {
    get_instance(e, &DataKey::LoanRegistry)
}

pub fn collateral_registry(e: &Env) -> Address {
    get_instance(e, &DataKey::CollateralRegistry)
}

pub fn debt_issuer(e: &Env) -> Address {
    get_instance(e, &DataKey::DebtIssuer)
}

pub fn cargo_issuer(e: &Env) -> Address {
    get_instance(e, &DataKey::CargoIssuer)
}

pub fn set_registries(e: &Env, loan_registry: &Address, collateral_registry: &Address) {
    e.storage()
        .instance()
        .set(&DataKey::LoanRegistry, loan_registry);
    e.storage()
        .instance()
        .set(&DataKey::CollateralRegistry, collateral_registry);
}

pub fn set_issuers(e: &Env, debt_issuer: &Address, cargo_issuer: &Address) {
    e.storage()
        .instance()
        .set(&DataKey::DebtIssuer, debt_issuer);
    e.storage()
        .instance()
        .set(&DataKey::CargoIssuer, cargo_issuer);
}

pub fn has_deal(e: &Env, loan_id: u32) -> bool {
    e.storage().persistent().has(&DataKey::Deal(loan_id))
}

/// Panics with [`DealTokenFactoryError::NotRegistered`] if the loan has none.
pub fn deal(e: &Env, loan_id: u32) -> Deal {
    let key = DataKey::Deal(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, DealTokenFactoryError::NotRegistered))
}

pub fn set_deal(e: &Env, loan_id: u32, deal: &Deal) {
    let key = DataKey::Deal(loan_id);
    e.storage().persistent().set(&key, deal);
    extend_persistent(e, &key);
}
