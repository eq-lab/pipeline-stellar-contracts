use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum DepositManagerError {
    NotInitialized = 1,
    RequestNotFound = 2,
    AlreadyClaimed = 3,
}
