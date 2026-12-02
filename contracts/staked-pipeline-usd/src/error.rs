use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum StakedPlusdError {
    /// `set_reporters` has not been called yet.
    NotConfigured = 1,
    /// The caller is not the reporter this function is reserved for.
    Unauthorized = 2,
    /// Amount must not be negative.
    InvalidAmount = 3,
    /// Share balances are frozen for the rest of a ledger with a carve-out,
    /// so the pocket's snapshot at that ledger stays exact.
    CarveOutLedger = 4,
    /// A deposit too small to buy a single share.
    ZeroShares = 5,
    /// `balance_at` was asked about a ledger with no carve-out: share
    /// balances are kept only for carve-out ledgers.
    NotCarveOutLedger = 6,
    /// `mint_with_max`: the shares cost more PLUSD than `max_assets`.
    MaxAssetsExceeded = 7,
    // Numbered clear of the minter's (1-33) and the access manager's (1-11)
    // codes. A contract error keeps its number through the calls that stake
    // (`record_wire_in`, `stake_fee`, `assign_wire_in` through `execute`), so
    // with a number they use, their callers would read it as theirs.
    /// `deposit`, `mint` or `mint_with_max` while the vault is impaired: a
    /// loss or a default left it under 1% of the PLUSD its shares were
    /// issued for at par (see `max_deposit`). `max_deposit` and `max_mint`
    /// are 0 then.
    VaultImpaired = 50,
}
