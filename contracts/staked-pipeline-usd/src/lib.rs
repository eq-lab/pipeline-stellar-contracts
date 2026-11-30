#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, token::TokenClient, vec, Address, BytesN, Env,
    IntoVal, MuxedAddress, String, Symbol,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::{
    math::{i128_fixed_point::mul_div_with_rounding, Rounding},
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use ttl::extend_instance;

use stellar_macros::{only_owner, when_not_paused};
use stellar_tokens::{
    fungible::{Base, ContractOverrides, FungibleToken},
    vault::{emit_deposit, FungibleVault, Vault, VaultTokenError},
};

mod error;
mod event;
mod storage;

pub use error::StakedPlusdError;
pub use storage::Reporters;

use storage as store;

#[contract]
pub struct StakedPipelineUSD;

#[contractimpl]
impl StakedPipelineUSD {
    pub fn __constructor(
        e: &Env,
        access_manager: Address,
        name: String,
        symbol: String,
        asset: Address,
        decimals_offset: u32,
    ) {
        extend_instance(e);
        Vault::set_asset(e, asset);
        Vault::set_decimals_offset(e, decimals_offset);
        Base::set_metadata(e, Self::decimals(e), name, symbol);
        ownable::set_owner(e, &access_manager);
    }

    // ################## REPORTERS ##################

    /// Moves up to `amount` of the vault's PLUSD to the pocket for a
    /// defaulted loan and opens it, owned by the share holders at the end of
    /// this ledger. Share balances are frozen for the rest of the ledger, so
    /// they are exactly the holders at the moment of the carve-out: whoever
    /// exited earlier in the ledger took pre-carve NAV and is out of the
    /// snapshot. The snapshot supply is passed to the pocket rather than read
    /// back by it (Soroban forbids re-entry). The minter first moves in the
    /// vested yield it holds for the share holders, and the carve-out's
    /// share of the rest, so the pocket takes that too: see
    /// `release_for_carve_out`. With no shares outstanding it moves nothing
    /// (and has nothing released): the pocket would have nobody to release
    /// to, and the loan is repaid like a live one (see the minter's
    /// `repay`). Works while paused. Returns what was moved.
    pub fn carve_out(e: &Env, caller: Address, loan_id: u32, amount: i128) -> i128 {
        let reporters = store::reporters(e);
        Self::require_reporter(e, &caller, &reporters.loan_registry);
        extend_instance(e);

        let supply_at_snapshot = Base::total_supply(e);
        let moved = if supply_at_snapshot > 0 {
            Self::release_for_carve_out(e, &reporters.minter, amount);
            Self::send_assets(e, &reporters.pocket, amount)
        } else {
            0
        };
        let snapshot_ledger = e.ledger().sequence();
        store::add_carve_out(e, snapshot_ledger);
        e.invoke_contract::<()>(
            &reporters.pocket,
            &Symbol::new(e, "open"),
            vec![
                e,
                loan_id.into_val(e),
                moved.into_val(e),
                snapshot_ledger.into_val(e),
                supply_at_snapshot.into_val(e),
            ],
        );

        event::CarvedOut {
            loan_id,
            amount,
            moved,
            snapshot_ledger,
        }
        .publish(e);
        moved
    }

    /// Moves up to `amount` of the vault's PLUSD to the minter, which burns
    /// it (a loss absorbed by every share holder). Works while paused.
    /// Returns what was moved.
    pub fn pull(e: &Env, caller: Address, amount: i128) -> i128 {
        let reporters = store::reporters(e);
        Self::require_reporter(e, &caller, &reporters.minter);
        extend_instance(e);

        let pulled = Self::send_assets(e, &reporters.minter, amount);
        event::Pulled { amount, pulled }.publish(e);
        pulled
    }

    #[only_owner]
    pub fn set_reporters(e: &Env, loan_registry: Address, minter: Address, pocket: Address) {
        extend_instance(e);
        store::set_reporters(
            e,
            &Reporters {
                loan_registry: loan_registry.clone(),
                minter: minter.clone(),
                pocket: pocket.clone(),
            },
        );
        event::ReportersSet {
            loan_registry,
            minter,
            pocket,
        }
        .publish(e);
    }

    // ################## VIEWS ##################

    /// `holder`'s share balance at the end of `ledger`, the one a pocket
    /// opened in that ledger pays `holder` by. Only carve-out ledgers are
    /// kept: fails with `NotCarveOutLedger` for any other. The supply at a
    /// carve-out is the pocket's `supply_at_snapshot`.
    pub fn balance_at(e: &Env, holder: Address, ledger: u32) -> i128 {
        let current = Base::balance(e, &holder);
        store::holder_at(e, &holder, ledger, current)
    }

    pub fn reporters(e: &Env) -> Reporters {
        store::reporters(e)
    }

    // ################## INTERNAL ##################

    fn require_reporter(e: &Env, caller: &Address, expected: &Address) {
        if caller != expected {
            panic_with_error!(e, StakedPlusdError::Unauthorized);
        }
        caller.require_auth();
    }

    /// Has the minter move into the vault the yield vested since its last
    /// release, so the deposit, mint, withdraw or redeem that follows is
    /// priced with it. Otherwise anyone could enter at the lower price,
    /// release, and exit with yield vested before they held shares.
    ///
    /// Skipped when the minter is the `operator`: it released just before
    /// calling in (`stake_for`), and Soroban forbids calling back into it.
    /// Nobody else can act as that operator: every entry point requires the
    /// operator's authorization (`deposit` and `mint` here, `withdraw` and
    /// `redeem` in OZ's `Vault`).
    ///
    /// Reverts while the minter is paused or before `set_reporters`, so a
    /// share is never priced without the vested yield. Runs inside `tracked`,
    /// after its carve-out-ledger check, so a refused call never reaches the
    /// minter.
    fn release_vested_yield(e: &Env, operator: &Address) {
        let minter = store::reporters(e).minter;
        if *operator != minter {
            e.invoke_contract::<i128>(&minter, &Symbol::new(e, "release_yield"), vec![e]);
        }
    }

    /// Has the minter move into the vault, before a carve-out of `amount`,
    /// the vested yield it holds for the share holders and the share of the
    /// rest the carve-out takes of the vault (all of it if it takes the
    /// whole vault). Without it, a default larger than the vault would leave
    /// that yield vesting to the share holders after the default while the
    /// shortfall fell on PLUSD outside the vault. Unlike
    /// `release_vested_yield`, works while the minter is paused, as the
    /// carve-out does.
    fn release_for_carve_out(e: &Env, minter: &Address, amount: i128) {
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

    /// Whether any shares exist. With none, whatever the vault holds (yield
    /// that vested in after the last exit, rounding dust, PLUSD a carve-out
    /// left) has no owner. OZ's pricing would hand it to the virtual shares,
    /// where nobody could ever claim it, and inflate the share price for
    /// every later deposit. Instead `to_shares` and `to_assets` price at
    /// 10^offset shares per PLUSD unit, and the next depositor takes it.
    fn has_shares(e: &Env) -> bool {
        Base::total_supply(e) > 0
    }

    /// OZ 0.7.1's `Vault::deposit` and `Vault::mint` after the price is set:
    /// takes `assets` from `from` and mints `shares` to `receiver`. This
    /// contract's `deposit` and `mint` can't call OZ's: those price with
    /// `Vault::preview_*` and would skip this contract's `preview_*`. The
    /// caller has authorized `operator` and checked `max_deposit` or
    /// `max_mint`. Refuses to mint zero shares.
    fn enter(
        e: &Env,
        assets: i128,
        shares: i128,
        receiver: &Address,
        from: &Address,
        operator: &Address,
    ) {
        if shares == 0 {
            panic_with_error!(e, StakedPlusdError::ZeroShares);
        }
        Vault::deposit_internal(e, receiver, assets, shares, from, operator);
        emit_deposit(e, operator, from, receiver, assets, shares);
    }

    /// OZ's `Vault::convert_to_shares_with_rounding`, except with no shares
    /// outstanding: then 10^offset shares per PLUSD unit (see `has_shares`).
    /// Same errors as OZ's in both cases.
    fn to_shares(e: &Env, assets: i128, rounding: Rounding) -> i128 {
        if Self::has_shares(e) {
            return Vault::convert_to_shares_with_rounding(e, assets, rounding);
        }
        if assets < 0 {
            panic_with_error!(e, VaultTokenError::VaultInvalidAssetsAmount);
        }
        mul_div_with_rounding(e, assets, Self::virtual_shares(e), 1, rounding)
    }

    /// The inverse of `to_shares`: OZ's
    /// `Vault::convert_to_assets_with_rounding`, except with no shares
    /// outstanding: then one PLUSD unit per 10^offset shares.
    fn to_assets(e: &Env, shares: i128, rounding: Rounding) -> i128 {
        if Self::has_shares(e) {
            return Vault::convert_to_assets_with_rounding(e, shares, rounding);
        }
        if shares < 0 {
            panic_with_error!(e, VaultTokenError::VaultInvalidSharesAmount);
        }
        mul_div_with_rounding(e, shares, 1, Self::virtual_shares(e), rounding)
    }

    /// The virtual shares OZ's pricing adds: 10^offset. OZ's
    /// `set_decimals_offset` caps the offset at 10, so this can't overflow.
    fn virtual_shares(e: &Env) -> i128 {
        10i128.pow(Vault::get_decimals_offset(e))
    }

    /// Transfers `min(amount, total_assets)` of the vault's PLUSD to `to`.
    fn send_assets(e: &Env, to: &Address, amount: i128) -> i128 {
        if amount < 0 {
            panic_with_error!(e, StakedPlusdError::InvalidAmount);
        }
        let sent = amount.min(Vault::total_assets(e));
        if sent > 0 {
            TokenClient::new(e, &Vault::query_asset(e)).transfer(
                &e.current_contract_address(),
                to,
                &sent,
            );
        }
        sent
    }

    /// Runs `op`, then snapshots the share balances `a` and `b` had before it
    /// at the latest carve-out, if `op` changed them (see `storage`). Refused
    /// in a ledger with a carve-out, whose snapshot is the end of that ledger.
    fn tracked<R>(e: &Env, a: &Address, b: Option<&Address>, op: impl FnOnce() -> R) -> R {
        let latest = store::latest_carve_out(e);
        if latest.is_some_and(|(_, ledger)| ledger == e.ledger().sequence()) {
            panic_with_error!(e, StakedPlusdError::CarveOutLedger);
        }
        let a_before = Base::balance(e, a);
        let b_before = b.map(|b| (b, Base::balance(e, b)));

        let result = op();

        if let Some((carve_out, _)) = latest {
            let snapshot_if_moved = |holder: &Address, before: i128| {
                if Base::balance(e, holder) != before {
                    store::snapshot_holder(e, holder, carve_out, before);
                }
            };
            snapshot_if_moved(a, a_before);
            if let Some((b, b_before)) = b_before {
                snapshot_if_moved(b, b_before);
            }
        }
        result
    }
}

#[contractimpl(contracttrait)]
impl FungibleToken for StakedPipelineUSD {
    type ContractType = Vault;

    fn decimals(e: &Env) -> u32 {
        Vault::decimals(e)
    }

    fn transfer(e: &Env, from: Address, to: MuxedAddress, amount: i128) {
        let to_address = to.address();
        Self::tracked(e, &from, Some(&to_address), || {
            Vault::transfer(e, &from, &to, amount)
        });
    }

    fn transfer_from(e: &Env, spender: Address, from: Address, to: Address, amount: i128) {
        Self::tracked(e, &from, Some(&to), || {
            Vault::transfer_from(e, &spender, &from, &to, amount)
        });
    }
}

#[contractimpl(contracttrait)]
impl FungibleVault for StakedPipelineUSD {
    /// OZ's rate, except with no shares outstanding: then 10^offset shares
    /// per PLUSD unit, whatever the vault holds (see `preview_deposit`).
    fn convert_to_shares(e: &Env, assets: i128) -> i128 {
        Self::to_shares(e, assets, Rounding::Floor)
    }

    /// OZ's rate, except with no shares outstanding: then one PLUSD unit per
    /// 10^offset shares, whatever the vault holds (see `preview_deposit`).
    fn convert_to_assets(e: &Env, shares: i128) -> i128 {
        Self::to_assets(e, shares, Rounding::Floor)
    }

    /// The shares `deposit` would mint for `assets` now, rounded down. With
    /// no shares outstanding, 10^offset shares per PLUSD unit, whatever the
    /// vault holds: the depositor takes the PLUSD left in it (yield that
    /// vested after the last exit, rounding dust), which OZ's pricing would
    /// leave to the virtual shares, out of anyone's reach.
    fn preview_deposit(e: &Env, assets: i128) -> i128 {
        Self::to_shares(e, assets, Rounding::Floor)
    }

    /// The PLUSD `mint` would take for `shares` now, rounded up. With no
    /// shares outstanding, one unit per 10^offset shares, whatever the vault
    /// holds (see `preview_deposit`).
    fn preview_mint(e: &Env, shares: i128) -> i128 {
        Self::to_assets(e, shares, Rounding::Ceil)
    }

    /// Takes `assets` PLUSD from `from` and mints the shares they buy to
    /// `receiver`, priced by `preview_deposit`: with no shares outstanding,
    /// 10^offset per PLUSD unit, and the depositor takes whatever PLUSD the
    /// vault holds. Returns the shares.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, `EnforcedPause` while this
    /// vault or the minter is paused, and `ZeroShares` if `assets` buys no
    /// share.
    #[when_not_paused]
    fn deposit(e: &Env, assets: i128, receiver: Address, from: Address, operator: Address) -> i128 {
        extend_instance(e);
        operator.require_auth();
        if assets > Self::max_deposit(e, receiver.clone()) {
            panic_with_error!(e, VaultTokenError::VaultExceededMaxDeposit);
        }
        Self::tracked(e, &receiver, None, || {
            Self::release_vested_yield(e, &operator);
            let shares = Self::preview_deposit(e, assets);
            Self::enter(e, assets, shares, &receiver, &from, &operator);
            shares
        })
    }

    /// Mints `shares` to `receiver` for the PLUSD they cost, taken from
    /// `from` and priced by `preview_mint`: with no shares outstanding, one
    /// unit per 10^offset shares, and the receiver takes whatever PLUSD the
    /// vault holds. Returns the PLUSD.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, `EnforcedPause` while this
    /// vault or the minter is paused, and `ZeroShares` if `shares` is 0.
    #[when_not_paused]
    fn mint(e: &Env, shares: i128, receiver: Address, from: Address, operator: Address) -> i128 {
        extend_instance(e);
        operator.require_auth();
        if shares > Self::max_mint(e, receiver.clone()) {
            panic_with_error!(e, VaultTokenError::VaultExceededMaxMint);
        }
        Self::tracked(e, &receiver, None, || {
            Self::release_vested_yield(e, &operator);
            let assets = Self::preview_mint(e, shares);
            Self::enter(e, assets, shares, &receiver, &from, &operator);
            assets
        })
    }

    /// Burns as many of `owner`'s shares as `assets` PLUSD is worth and
    /// sends the PLUSD to `receiver`. Returns the shares burned.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, and `EnforcedPause` while this
    /// vault or the minter is paused.
    #[when_not_paused]
    fn withdraw(
        e: &Env,
        assets: i128,
        receiver: Address,
        owner: Address,
        operator: Address,
    ) -> i128 {
        extend_instance(e);
        Self::tracked(e, &owner, None, || {
            Self::release_vested_yield(e, &operator);
            Vault::withdraw(e, assets, receiver, owner.clone(), operator)
        })
    }

    /// Burns `owner`'s `shares` and sends the PLUSD they are worth to
    /// `receiver`. Returns the PLUSD.
    ///
    /// Has the minter release the vested yield into the vault first, so the
    /// price includes it. Fails with `NotConfigured` before `set_reporters`,
    /// `CarveOutLedger` in a carve-out ledger, and `EnforcedPause` while this
    /// vault or the minter is paused.
    #[when_not_paused]
    fn redeem(e: &Env, shares: i128, receiver: Address, owner: Address, operator: Address) -> i128 {
        extend_instance(e);
        Self::tracked(e, &owner, None, || {
            Self::release_vested_yield(e, &operator);
            Vault::redeem(e, shares, receiver, owner.clone(), operator)
        })
    }
}

#[contractimpl(contracttrait)]
impl Ownable for StakedPipelineUSD {}

#[contractimpl(contracttrait)]
impl Pausable for StakedPipelineUSD {
    #[only_owner]
    fn pause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::pause(e);
    }

    #[only_owner]
    fn unpause(e: &Env, _caller: Address) {
        extend_instance(e);
        pausable::unpause(e);
    }
}

#[contractimpl]
impl Upgradeable for StakedPipelineUSD {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}

#[cfg(test)]
mod test;
