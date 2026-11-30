//! Every cross-contract call the vault makes, in one place. The minter and
//! the pocket are called by function name: their crates depend on this one,
//! so their clients can't be used here.
use soroban_sdk::{token::TokenClient, vec, Address, Env, IntoVal, Symbol};
use stellar_tokens::vault::Vault;

// ################## PLUSD ##################

/// The PLUSD the vault holds (OZ's `Vault::total_assets`). The entry points
/// price with it after their release, and `pull` and `carve_out` move at
/// most it. Not the `total_assets` view, which adds the minter's releasable
/// yield and calls the minter for it.
pub fn plusd_held(e: &Env) -> i128 {
    Vault::total_assets(e)
}

/// Sends `amount` of the vault's PLUSD to `to`.
pub fn plusd_send(e: &Env, to: &Address, amount: i128) {
    TokenClient::new(e, &Vault::query_asset(e)).transfer(
        &e.current_contract_address(),
        to,
        &amount,
    );
}

// ################## MINTER ##################

/// The minter's `release_yield`: moves into the vault the yield vested since
/// the last release. Fails while the minter is paused.
pub fn minter_release_yield(e: &Env, minter: &Address) {
    e.invoke_contract::<i128>(minter, &Symbol::new(e, "release_yield"), vec![e]);
}

/// The minter's `release_for_carve_out`: before a carve-out of `amount`,
/// moves into the vault the vested yield and the carve-out's share of the
/// yield it still holds. Works while the minter is paused.
pub fn minter_release_for_carve_out(e: &Env, minter: &Address, amount: i128) {
    e.invoke_contract::<i128>(
        minter,
        &Symbol::new(e, "release_for_carve_out"),
        vec![
            e,
            e.current_contract_address().into_val(e),
            amount.into_val(e),
        ],
    );
}

/// The minter's `releasable_yield`: what its `release_yield` would move into
/// the vault now. Not paused with the minter. Missing from minter builds
/// from before yield vesting, so the minter is upgraded before the vault.
pub fn minter_releasable_yield(e: &Env, minter: &Address) -> i128 {
    e.invoke_contract(minter, &Symbol::new(e, "releasable_yield"), vec![e])
}

// ################## POCKET ##################

/// The pocket's `open`: opens `loan_id`'s pocket with the `amount` carved
/// out into it, owned by the `supply` shares outstanding at the end of
/// `snapshot_ledger`.
pub fn pocket_open(
    e: &Env,
    pocket: &Address,
    loan_id: u32,
    amount: i128,
    snapshot_ledger: u32,
    supply: i128,
) {
    e.invoke_contract::<()>(
        pocket,
        &Symbol::new(e, "open"),
        vec![
            e,
            loan_id.into_val(e),
            amount.into_val(e),
            snapshot_ledger.into_val(e),
            supply.into_val(e),
        ],
    );
}
