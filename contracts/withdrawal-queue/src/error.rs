use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum WithdrawalQueueError {
    NotInitialized = 1,
    TooEarly = 2,
    InvalidRate = 3,
    InvalidAmount = 4,
    // 5 was `AlreadyInShutdown`, retired when `set_rate` became repeatable.
    /// The request's user is not authorized on the share token (PLUSD): frozen
    /// by the whitelist admin, or holding no PLUSD trustline.
    UserFrozen = 6,
}
