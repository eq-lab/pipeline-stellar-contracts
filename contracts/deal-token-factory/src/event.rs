use soroban_sdk::{contractevent, Address};

/// * topics - `["deal_registered", loan_id: u32]`
/// * data - `[debt: Address, cargo: Address]`
#[contractevent]
#[derive(Clone)]
pub struct DealRegistered {
    #[topic]
    pub loan_id: u32,
    pub debt: Address,
    pub cargo: Address,
}

/// The capital wallet's DEBT balance was brought to the loan's outstanding.
///
/// * topics - `["debt_synced", loan_id: u32]`
/// * data - `[target: i128, previous: i128, minted: i128, clawed: i128]`
#[contractevent]
#[derive(Clone)]
pub struct DebtSynced {
    #[topic]
    pub loan_id: u32,
    pub target: i128,
    pub previous: i128,
    pub minted: i128,
    pub clawed: i128,
}

/// The factory's CARGO balance was brought to the loan's pledged cargo.
///
/// * topics - `["cargo_synced", loan_id: u32]`
/// * data - `[target: i128, previous: i128, minted: i128, burned: i128]`
#[contractevent]
#[derive(Clone)]
pub struct CargoSynced {
    #[topic]
    pub loan_id: u32,
    pub target: i128,
    pub previous: i128,
    pub minted: i128,
    pub burned: i128,
}

/// * topics - `["registries_set"]`
/// * data - `[loan_registry: Address, collateral_registry: Address]`
#[contractevent]
#[derive(Clone)]
pub struct RegistriesSet {
    pub loan_registry: Address,
    pub collateral_registry: Address,
}

/// * topics - `["issuers_set"]`
/// * data - `[debt_issuer: Address, cargo_issuer: Address]`
#[contractevent]
#[derive(Clone)]
pub struct IssuersSet {
    pub debt_issuer: Address,
    pub cargo_issuer: Address,
}
