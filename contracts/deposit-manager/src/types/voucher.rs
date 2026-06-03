use soroban_sdk::{contracttype, Address};

#[contracttype]
#[derive(Clone)]
pub struct Voucher {
    pub request_id: u128,
    pub sender: Address,
    pub amount: i128,
}
