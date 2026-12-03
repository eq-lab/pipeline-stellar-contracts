use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum PocketError {
    /// The loan already has a pocket with holders.
    PocketExists = 1,
    /// The loan has no pocket.
    NoPocket = 2,
    /// Amount must not be negative.
    InvalidAmount = 3,
    /// `unrelease` after a holder has claimed from the pocket.
    AlreadyClaimed = 4,
    /// `PLUSD.authorized(holder)` is false.
    HolderNotAuthorized = 5,
    /// `unrelease` exceeds the principal repaid (released, reserved, or
    /// burned since) or the interest released.
    ExceedsReleased = 6,
    /// The pocket opened with no shares outstanding: nobody could claim
    /// PLUSD put in it or released from it.
    NoHolders = 7,
}
