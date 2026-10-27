use soroban_sdk::{contractevent, Address};

/// * topics - `["deal_registered", loan_id: u32]`
/// * data - `[debt: Address]`
#[contractevent]
#[derive(Clone)]
pub struct DealRegistered {
    #[topic]
    pub loan_id: u32,
    pub debt: Address,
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

/// * topics - `["loan_registry_set"]`
/// * data - `[loan_registry: Address]`
#[contractevent]
#[derive(Clone)]
pub struct LoanRegistrySet {
    pub loan_registry: Address,
}

/// * topics - `["debt_issuer_set"]`
/// * data - `[debt_issuer: Address]`
#[contractevent]
#[derive(Clone)]
pub struct DebtIssuerSet {
    pub debt_issuer: Address,
}
