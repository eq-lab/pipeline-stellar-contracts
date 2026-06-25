use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum YieldMinterError {
    /// Both the staker and treasury amounts are zero — nothing to mint.
    ZeroAmounts = 1,
    /// The new treasury equals the current one.
    SameValue = 2,
    /// A `u128` amount did not fit into the `i128` the token mint expects.
    AmountOverflow = 3,
    /// The caller is not authorized by the access-manager to call this method.
    Unauthorized = 4,
    /// The storage value is not initialized
    NotInitialized = 5,
}
