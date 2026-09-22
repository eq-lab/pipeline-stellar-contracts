use soroban_sdk::{contractevent, Address};

/// Emitted when a deal is registered, deploying its `DEBT<counter>`/
/// `CARGO<counter>` token pair.
///
/// * topics - `["deal_registered", counter: u32, issuer: Address]`
/// * data - `[debt: Address, cargo: Address]`
#[contractevent]
#[derive(Clone)]
pub struct DealRegistered {
    #[topic]
    pub counter: u32,
    #[topic]
    pub issuer: Address,
    pub debt: Address,
    pub cargo: Address,
}
