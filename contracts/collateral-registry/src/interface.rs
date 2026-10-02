//! Redeclared shapes of the bits of `loan-registry`'s public interface this
//! contract reads. No Cargo dependency on `loan-registry` itself — calls go
//! through `invoke_contract`, matching the loose-coupling convention used
//! elsewhere in this workspace (e.g. `minter`).
use soroban_sdk::contracttype;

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
pub struct LoanMoney {
    pub disbursed: u128,
    pub repaid: u128,
    pub written_down: u128,
    pub outstanding: u128,
    pub accrued_interest: u128,
    pub carved_out: bool,
}
