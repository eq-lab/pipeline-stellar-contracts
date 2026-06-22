use soroban_sdk::{contracttype, panic_with_error, Address, BytesN, Env};

use crate::error::DepositManagerError;

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateLimitConfig {
    pub tx_limit: i128,
    pub window_limit: i128,
    pub window: u64,
    pub shift: u64,
}

impl RateLimitConfig {
    pub fn require_valid(&self, e: &Env) {
        if self.window == 0
            || self.tx_limit < 0
            || self.window_limit <= 0
            || self.tx_limit > self.window_limit
        {
            panic_with_error!(e, DepositManagerError::WrongValue);
        }
    }
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DepositManagerConfig {
    pub asset: Address,
    pub share: Address,
    pub custodian: Address,
    pub verifier: BytesN<32>,
    pub min_deposit: i128,
}
