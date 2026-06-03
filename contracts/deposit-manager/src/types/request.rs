use soroban_sdk::{contracttype, Address};

#[contracttype]
#[derive(Clone)]
pub struct Request {
    pub user: Address,
    pub amount: i128,
    pub timestamp: u64,
    pub claimed: bool,
}
