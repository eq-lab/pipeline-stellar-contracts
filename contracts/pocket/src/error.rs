use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum PocketError {
    /// The loan already has a pocket.
    PocketExists = 1,
    /// The loan has no pocket.
    NoPocket = 2,
    /// Amount must not be negative.
    InvalidAmount = 3,
    /// Holders already claimed PLUSD that `unrelease` would take back.
    AlreadyClaimed = 4,
    /// `PLUSD.authorized(holder)` is false.
    HolderNotAuthorized = 5,
    /// `unrelease` exceeds what was released.
    ExceedsReleased = 6,
}
