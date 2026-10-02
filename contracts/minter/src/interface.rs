//! Redeclared shapes of other contracts' types, decoded by `invoke_contract`.
use soroban_sdk::contracttype;

/// Mirrors `loan_registry::RepaymentData`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepaymentData {
    pub offtaker_received: u128,
    pub senior_principal_repaid: u128,
    pub senior_interest: u128,
    pub equity_distributed: u128,
    pub mgmt_fee: u128,
    pub perf_fee: u128,
    pub oet_alloc: u128,
}

#[contracttype]
pub struct CanCall {
    pub immediate: bool,
    pub delay: u64,
}
