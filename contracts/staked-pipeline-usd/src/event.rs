use soroban_sdk::{contractevent, Address};

/// Emitted when a defaulted loan's PLUSD is moved to its pocket.
///
/// * topics - `["carved_out", loan_id: u32]`
/// * data - `[amount: i128, moved: i128, snapshot_ledger: u32]`
#[contractevent]
#[derive(Clone)]
pub struct CarvedOut {
    #[topic]
    pub loan_id: u32,
    pub amount: i128,
    pub moved: i128,
    pub snapshot_ledger: u32,
}

/// Emitted when the minter pulls PLUSD out of the vault to burn it.
///
/// * topics - `["pulled"]`
/// * data - `[amount: i128, pulled: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Pulled {
    pub amount: i128,
    pub pulled: i128,
}

/// Emitted when the minter burns `owner`'s shares, taking the PLUSD they
/// were worth.
///
/// * topics - `["shares_burned", owner: Address]`
/// * data - `[shares: i128, assets: i128]`
#[contractevent]
#[derive(Clone)]
pub struct SharesBurned {
    #[topic]
    pub owner: Address,
    pub shares: i128,
    pub assets: i128,
}

/// * topics - `["reporters_set"]`
/// * data - `[loan_registry: Address, minter: Address, pocket: Address]`
#[contractevent]
#[derive(Clone)]
pub struct ReportersSet {
    pub loan_registry: Address,
    pub minter: Address,
    pub pocket: Address,
}
