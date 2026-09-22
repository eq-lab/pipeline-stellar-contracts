use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum DealTokenFactoryError {
    /// `issuer` is a contract address; the classic Stellar asset it issues
    /// must be backed by a classic (`G...`) account.
    IssuerMustBeAccount = 1,
    /// `counter`'s decimal representation doesn't fit alongside the `DEBT`/
    /// `CARGO` prefix within the 12-byte classic asset code limit.
    CounterTooLarge = 2,
}
