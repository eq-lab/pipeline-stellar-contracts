use soroban_sdk::{contractevent, Address};

/// Emitted when yield is minted: `s_plusd_amount` of PLUSD to the staked vault
/// (accruing to stakers) and `treasury_amount` to the treasury (fees).
///
/// * topics - `["yield_minted"]`
/// * data - `[s_plusd_amount: u128, treasury_amount: u128]`
#[contractevent]
#[derive(Clone)]
pub struct YieldMinted {
    pub s_plusd_amount: u128,
    pub treasury_amount: u128,
}

/// Emitted when the treasury address is set.
///
/// * topics - `["treasury_set"]`
/// * data - `[treasury: Address]`
#[contractevent]
#[derive(Clone)]
pub struct TreasurySet {
    pub treasury: Address,
}
