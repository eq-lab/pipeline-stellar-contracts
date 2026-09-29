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
