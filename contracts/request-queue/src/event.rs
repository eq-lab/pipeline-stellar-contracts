use soroban_sdk::{contractevent, Address};

#[contractevent]
#[derive(Clone)]
pub struct RequestEnqueued {
    #[topic]
    pub request_id: u128,
    #[topic]
    pub user: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone)]
pub struct RequestClaimed {
    #[topic]
    pub request_id: u128,
    #[topic]
    pub user: Address,
    pub amount: i128,
}
