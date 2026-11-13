//! Redeclared shapes of the bits of `loan-registry`'s and `access-manager`'s
//! public interfaces this contract reads. No Cargo dependency on either —
//! calls go through `invoke_contract`, matching the loose-coupling convention
//! used elsewhere in this workspace (e.g. `minter`).
use soroban_sdk::{contracttype, BytesN};

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanCall {
    pub immediate: bool,
    pub delay: u64,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoanStatus {
    Approved,
    Performing,
    WatchList,
    Default,
    Closed,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmutableLoanData {
    pub borrower_ref: BytesN<32>,
    pub original_facility_size: u128,
    pub original_senior_tranche: u128,
    pub original_equity_tranche: u128,
    pub original_offtaker_price: u128,
    pub senior_interest_rate: u32,
    pub origination_date: u64,
    pub original_maturity_date: u64,
}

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
