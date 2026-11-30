#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, Address, BytesN, Env, MuxedAddress, String,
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
mod external;
mod storage;

pub use error::StakedPlusdError;
pub use storage::Reporters;

use external as ext;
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
        ext::pocket_open(
            e,
            &reporters.pocket,
            loan_id,
            moved,
            snapshot_ledger,
            supply_at_snapshot,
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

    /// Moves up to `amount` of the PLUSD the vault holds to the minter, which
    /// burns it (a loss absorbed by every share holder). Works while paused.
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

    // ################## BOUNDED MINT ##################

    /// `mint` with a cap on the PLUSD it takes (ERC-5143's `mint` with
    /// `maxAmount`), and the way to mint from a wallet: `from` pays
    /// `max_assets`, an amount the signer chose, and the vault sends back
    /// what it is above the cost of `shares`, priced as `mint` prices them.
    /// A signed `mint` names the cost found at simulation instead, which
    /// vesting yield has raised by the time it applies. Through an
    /// operator, the operator's PLUSD allowance from `from` goes down by
    /// all of `max_assets`. Returns the PLUSD the shares cost.
    ///
    /// Fails with `MaxAssetsExceeded` if that cost is above `max_assets`,
    /// and as `mint` does otherwise.
    #[when_not_paused]
    pub fn mint_with_max(
        e: &Env,
        shares: i128,
        max_assets: i128,
        receiver: Address,
        from: Address,
        operator: Address,
    ) -> i128 {
        Self::mint_shares(e, shares, Some(max_assets), &receiver, &from, &operator)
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
            ext::minter_release_yield(e, &minter);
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
        ext::minter_release_for_carve_out(e, minter, amount);
    }

    /// `mint` (`max_assets` `None`: `from` pays the cost) and
    /// `mint_with_max` (`from` pays `max_assets`, and the rest is sent back):
    /// mints `shares` to `receiver` for the PLUSD they cost after the
    /// release. Returns that cost.
    fn mint_shares(
        e: &Env,
        shares: i128,
        max_assets: Option<i128>,
        receiver: &Address,
        from: &Address,
        operator: &Address,
    ) -> i128 {
        extend_instance(e);
        operator.require_auth();
        if shares > Self::max_mint(e, receiver.clone()) {
            panic_with_error!(e, VaultTokenError::VaultExceededMaxMint);
        }
        Self::tracked(e, receiver, None, || {
            Self::release_vested_yield(e, operator);
            let assets = Self::to_assets(e, shares, ext::plusd_held(e), Rounding::Ceil);
            let paid = max_assets.unwrap_or(assets);
            if assets > paid {
                panic_with_error!(e, StakedPlusdError::MaxAssetsExceeded);
            }
            Self::enter(e, paid, assets, shares, receiver, from, operator);
            if max_assets.is_some() {
                // Sent even when it is 0, so the transaction touches the same
                // keys and emits the same events whatever the cost turns out
                // to be when it applies: it may touch only the keys its
                // simulation found, and its fee was set from that.
                ext::plusd_send(e, from, paid - assets);
            }
            assets
        })
    }

    /// OZ 0.7.1's `Vault::deposit` and `Vault::mint` after the price is set:
    /// takes `paid` from `from`, mints `shares` to `receiver`, and emits the
    /// deposit of `assets` for them. `paid` is `assets` except in
    /// `mint_with_max`, which sends the rest back itself. This contract's
    /// `deposit` and `mint` can't call OZ's: those price with
    /// `Vault::preview_*` and would skip this contract's pricing. The caller
    /// has authorized `operator` and checked `max_deposit` or `max_mint`.
    /// Refuses to mint zero shares.
    fn enter(
        e: &Env,
        paid: i128,
        assets: i128,
        shares: i128,
        receiver: &Address,
        from: &Address,
        operator: &Address,
    ) {
        if shares == 0 {
            panic_with_error!(e, StakedPlusdError::ZeroShares);
        }
        Vault::deposit_internal(e, receiver, paid, shares, from, operator);
        emit_deposit(e, operator, from, receiver, assets, shares);
    }

    /// The shares `assets` PLUSD buys with the vault priced at `vault_assets`
    /// (see `price`): OZ's `Vault::convert_to_shares_with_rounding` with the
    /// vault's PLUSD passed in. Same errors as OZ's.
    fn to_shares(e: &Env, assets: i128, vault_assets: i128, rounding: Rounding) -> i128 {
        if assets < 0 {
            panic_with_error!(e, VaultTokenError::VaultInvalidAssetsAmount);
        }
        let (supply, plusd) = Self::price(e, vault_assets);
        mul_div_with_rounding(e, assets, supply, plusd, rounding)
    }

    /// The inverse of `to_shares`: OZ's
    /// `Vault::convert_to_assets_with_rounding` with the vault's PLUSD
    /// passed in.
    fn to_assets(e: &Env, shares: i128, vault_assets: i128, rounding: Rounding) -> i128 {
        if shares < 0 {
            panic_with_error!(e, VaultTokenError::VaultInvalidSharesAmount);
        }
        let (supply, plusd) = Self::price(e, vault_assets);
        mul_div_with_rounding(e, shares, plusd, supply, rounding)
    }

    /// The share price as (shares, PLUSD) with the vault priced at
    /// `vault_assets`: the PLUSD it holds (`ext::plusd_held`) in the entry
    /// points, after their release, and that plus the minter's releasable
    /// yield (the `total_assets` view) in the views.
    ///
    /// With shares outstanding, OZ's `total_supply + 10^offset` and
    /// `vault_assets + 1`, so OZ's `Vault::withdraw` and `Vault::redeem`
    /// price the same way. With none, 10^offset and 1, whatever the vault
    /// holds: then that PLUSD (yield that vested in after the last exit,
    /// rounding dust, PLUSD a carve-out left) has no owner. OZ's pricing
    /// would hand it to the virtual shares, where nobody could ever claim
    /// it, and inflate the share price for every later deposit. Instead the
    /// next depositor takes it.
    fn price(e: &Env, vault_assets: i128) -> (i128, i128) {
        let virtual_shares = Self::virtual_shares(e);
        let supply = Base::total_supply(e);
        if supply == 0 {
            return (virtual_shares, 1);
        }
        let shares = supply
            .checked_add(virtual_shares)
            .unwrap_or_else(|| panic_with_error!(e, VaultTokenError::MathOverflow));
        let plusd = vault_assets
            .checked_add(1)
            .unwrap_or_else(|| panic_with_error!(e, VaultTokenError::MathOverflow));
        (shares, plusd)
    }

    /// The virtual shares OZ's pricing adds: 10^offset. OZ's
    /// `set_decimals_offset` caps the offset at 10, so this can't overflow.
    fn virtual_shares(e: &Env) -> i128 {
        10i128.pow(Vault::get_decimals_offset(e))
    }

    /// Transfers `min(amount, PLUSD the vault holds)` to `to`.
    fn send_assets(e: &Env, to: &Address, amount: i128) -> i128 {
        if amount < 0 {
            panic_with_error!(e, StakedPlusdError::InvalidAmount);
        }
        let sent = amount.min(ext::plusd_held(e));
        if sent > 0 {
            ext::plusd_send(e, to, sent);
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
    // The views below price with `total_assets`, so they quote what the
    // entry points would do in this ledger.

    /// The PLUSD the vault holds plus the minter's `releasable_yield`: what a
    /// deposit, mint, withdraw or redeem would price shares with now, after
    /// releasing it. Before `set_reporters`, what the vault holds alone.
    ///
    /// Not the PLUSD the vault holds: the minter's `pending_yield` counts the
    /// releasable yield too. Fails, as every view built on it, when the
    /// minter can't answer: inside a minter call, or on a minter build
    /// without `releasable_yield`.
    fn total_assets(e: &Env) -> i128 {
        // The entry points never call this: they price after their own
        // release, with nothing left to add, from the PLUSD the vault holds
        // (`ext::plusd_held`), and from the minter's `stake_for` the minter
        // is on the stack (Soroban forbids re-entry). For the same reason no
        // contract may call the views from inside a minter call.
        let held = ext::plusd_held(e);
        let Some(reporters) = store::try_reporters(e) else {
            return held;
        };
        held.checked_add(ext::minter_releasable_yield(e, &reporters.minter))
            .unwrap_or_else(|| panic_with_error!(e, VaultTokenError::MathOverflow))
    }

    /// OZ's rate at `total_assets`, so with the minter's releasable yield
    /// included, except with no shares outstanding: then 10^offset shares
    /// per PLUSD unit, whatever the vault holds (see `preview_deposit`).
    fn convert_to_shares(e: &Env, assets: i128) -> i128 {
        Self::to_shares(e, assets, Self::total_assets(e), Rounding::Floor)
    }

    /// OZ's rate at `total_assets`, so with the minter's releasable yield
    /// included, except with no shares outstanding: then one PLUSD unit per
    /// 10^offset shares, whatever the vault holds (see `preview_deposit`).
    fn convert_to_assets(e: &Env, shares: i128) -> i128 {
        Self::to_assets(e, shares, Self::total_assets(e), Rounding::Floor)
    }

    /// The PLUSD `owner`'s shares are worth now, rounded down: the most
    /// `withdraw` lets it take.
    fn max_withdraw(e: &Env, owner: Address) -> i128 {
        let shares = Base::balance(e, &owner);
        Self::to_assets(e, shares, Self::total_assets(e), Rounding::Floor)
    }

    /// The shares `deposit` would mint for `assets` now, rounded down. With
    /// no shares outstanding, 10^offset shares per PLUSD unit, whatever the
    /// vault holds: the depositor takes the PLUSD left in it (yield that
    /// vested after the last exit, rounding dust), which OZ's pricing would
    /// leave to the virtual shares, out of anyone's reach.
    fn preview_deposit(e: &Env, assets: i128) -> i128 {
        Self::to_shares(e, assets, Self::total_assets(e), Rounding::Floor)
    }

    /// The PLUSD `mint` would take for `shares` now, rounded up. With no
    /// shares outstanding, one unit per 10^offset shares, whatever the vault
    /// holds (see `preview_deposit`).
    fn preview_mint(e: &Env, shares: i128) -> i128 {
        Self::to_assets(e, shares, Self::total_assets(e), Rounding::Ceil)
    }

    /// The shares `withdraw` would burn for `assets` now, rounded up.
    fn preview_withdraw(e: &Env, assets: i128) -> i128 {
        Self::to_shares(e, assets, Self::total_assets(e), Rounding::Ceil)
    }

    /// The PLUSD `redeem` would pay for `shares` now, rounded down.
    fn preview_redeem(e: &Env, shares: i128) -> i128 {
        Self::to_assets(e, shares, Self::total_assets(e), Rounding::Floor)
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
            let shares = Self::to_shares(e, assets, ext::plusd_held(e), Rounding::Floor);
            Self::enter(e, assets, assets, shares, &receiver, &from, &operator);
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
    ///
    /// Not for wallets: while yield vests, the cost rises every second, and
    /// a transaction signed for the cost found at simulation fails when it
    /// applies. Use `deposit` or `mint_with_max` instead. A contract can
    /// call it: `preview_mint` in the same transaction gives the cost to
    /// authorize.
    #[when_not_paused]
    fn mint(e: &Env, shares: i128, receiver: Address, from: Address, operator: Address) -> i128 {
        Self::mint_shares(e, shares, None, &receiver, &from, &operator)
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
