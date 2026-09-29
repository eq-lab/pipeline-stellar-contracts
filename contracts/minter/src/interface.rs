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

/// Mirrors `loan_registry::LoanMoney`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoanMoney {
    pub disbursed: u128,
    pub repaid: u128,
    pub written_down: u128,
    pub outstanding: u128,
    pub accrued_interest: u128,
    pub carved_out: bool,
}

#[contracttype]
pub struct CanCall {
    pub immediate: bool,
    pub delay: u64,
}
