use soroban_sdk::{contracttype, panic_with_error, Address, Env};
use ttl::extend_persistent;

use crate::error::DealTokenFactoryError;

/// A deal's token.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deal {
    pub debt: Address,
}

/// Deployments upgraded from the CARGO version still hold `CollateralRegistry`,
/// `CargoIssuer` and `Deal(u32)` (a DEBT/CARGO pair) entries; nothing reads them.
#[contracttype]
pub enum DataKey {
    LoanRegistry,
    DebtIssuer,
    DebtDeal(u32),
}

fn get_instance(e: &Env, key: &DataKey) -> Address {
    e.storage().instance().get(key).unwrap()
}

pub fn loan_registry(e: &Env) -> Address {
    get_instance(e, &DataKey::LoanRegistry)
}

pub fn debt_issuer(e: &Env) -> Address {
    get_instance(e, &DataKey::DebtIssuer)
}

pub fn set_loan_registry(e: &Env, loan_registry: &Address) {
    e.storage()
        .instance()
        .set(&DataKey::LoanRegistry, loan_registry);
}

pub fn set_debt_issuer(e: &Env, debt_issuer: &Address) {
    e.storage()
        .instance()
        .set(&DataKey::DebtIssuer, debt_issuer);
}

pub fn has_deal(e: &Env, loan_id: u32) -> bool {
    e.storage().persistent().has(&DataKey::DebtDeal(loan_id))
}

/// Panics with [`DealTokenFactoryError::NotRegistered`] if the loan has none.
pub fn deal(e: &Env, loan_id: u32) -> Deal {
    let key = DataKey::DebtDeal(loan_id);
    e.storage()
        .persistent()
        .get(&key)
        .inspect(|_| extend_persistent(e, &key))
        .unwrap_or_else(|| panic_with_error!(e, DealTokenFactoryError::NotRegistered))
}

pub fn set_deal(e: &Env, loan_id: u32, deal: &Deal) {
    let key = DataKey::DebtDeal(loan_id);
    e.storage().persistent().set(&key, deal);
    extend_persistent(e, &key);
}
