#![no_std]
//! Holds each defaulted loan's PLUSD from the day of default. The PLUSD is
//! owned by that day's sPLUSD holders, by snapshot: recoveries are released
//! to them to claim, write-downs are burned.
use soroban_sdk::{
    contract, contractimpl, panic_with_error,
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, Symbol, I256,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::{
    pausable::{self as pausable, Pausable},
    upgradeable::{self as upgradeable, Upgradeable},
};
use stellar_macros::{only_owner, when_not_paused};
use ttl::extend_instance;

mod error;
mod event;
mod storage;

pub use error::PocketError;
pub use storage::{PocketData, Reporters};

use storage as store;

#[cfg(test)]
mod test;

fn require_non_negative(e: &Env, amount: i128) {
    if amount < 0 {
        panic_with_error!(e, PocketError::InvalidAmount);
    }
}

#[contract]
pub struct Pocket;

#[contractimpl]
impl Pocket {
    /// * `owner` - The access-manager.
    /// * `staked_plusd` - The sPLUSD vault: opens pockets, and its balance
    ///   history decides the claims. Its underlying asset is taken as PLUSD.
    /// * `loan_registry` - Burns from pockets on write-down.
    /// * `minter` - Releases recoveries.
    pub fn __constructor(
        e: &Env,
        owner: Address,
        staked_plusd: Address,
        loan_registry: Address,
        minter: Address,
    ) {
        extend_instance(e);
        ownable::set_owner(e, &owner);
        Self::store_reporters(e, staked_plusd, loan_registry, minter);
    }

    // ################## REPORTERS ##################

    /// Opens the loan's pocket with the `amount` of PLUSD sPLUSD just moved
    /// here, owned by the share holders at the end of `snapshot_ledger`.
    /// sPLUSD passes its total supply at that ledger (the pocket cannot call
    /// back into it mid-`carve_out`: Soroban forbids re-entry).
    pub fn open(
        e: &Env,
        loan_id: u32,
        amount: i128,
        snapshot_ledger: u32,
        supply_at_snapshot: i128,
    ) {
        let staked_plusd = store::reporters(e).staked_plusd;
        staked_plusd.require_auth();
        extend_instance(e);
        require_non_negative(e, amount);
        require_non_negative(e, supply_at_snapshot);
        if store::has_pocket(e, loan_id) {
            panic_with_error!(e, PocketError::PocketExists);
        }

        store::set_pocket(
            e,
            loan_id,
            &PocketData {
                snapshot_ledger,
                supply_at_snapshot,
                held: amount,
                released_total: 0,
                burned_total: 0,
                claimed_total: 0,
            },
        );
        event::PocketOpened {
            loan_id,
            amount,
            snapshot_ledger,
            supply_at_snapshot,
        }
        .publish(e);
    }

    /// Books a recovery: up to `principal` of the held PLUSD, plus the
    /// `interest` PLUSD the minter just minted here, become claimable.
    /// Principal beyond what the pocket holds (the part of the loan the vault
    /// could not cover at default) has no PLUSD here to release. Returns the
    /// principal released, which `unrelease` must be given back.
    pub fn release(e: &Env, loan_id: u32, principal: i128, interest: i128) -> i128 {
        store::reporters(e).minter.require_auth();
        extend_instance(e);
        require_non_negative(e, principal);
        require_non_negative(e, interest);

        let mut pocket = store::pocket(e, loan_id);
        let released = principal.min(pocket.held);
        pocket.held -= released;
        pocket.released_total += released + interest;
        store::set_pocket(e, loan_id, &pocket);

        event::Released {
            loan_id,
            principal,
            released,
            interest,
        }
        .publish(e);
        released
    }

    /// Reverses a `release`: `principal` (as `release` returned it) goes back
    /// to held and the `interest` PLUSD is burned. Refused once any holder
    /// has claimed: entitlements are pro-rata of `released_total`, so
    /// shrinking it after a claim lets earlier claimers keep the excess and
    /// later claims take it from `held`.
    pub fn unrelease(e: &Env, loan_id: u32, principal: i128, interest: i128) {
        store::reporters(e).minter.require_auth();
        extend_instance(e);
        require_non_negative(e, principal);
        require_non_negative(e, interest);

        let mut pocket = store::pocket(e, loan_id);
        let amount = principal + interest;
        if amount > pocket.released_total {
            panic_with_error!(e, PocketError::ExceedsReleased);
        }
        if pocket.claimed_total > 0 {
            panic_with_error!(e, PocketError::AlreadyClaimed);
        }
        pocket.held += principal;
        pocket.released_total -= amount;
        store::set_pocket(e, loan_id, &pocket);
        Self::burn_own(e, interest);

        event::Unreleased {
            loan_id,
            principal,
            interest,
        }
        .publish(e);
    }

    /// Write-down: burns up to `amount` of the PLUSD the pocket still holds.
    /// Returns what was burned.
    pub fn burn(e: &Env, loan_id: u32, amount: i128) -> i128 {
        store::reporters(e).loan_registry.require_auth();
        extend_instance(e);
        require_non_negative(e, amount);

        let mut pocket = store::pocket(e, loan_id);
        let burned = amount.min(pocket.held);
        pocket.held -= burned;
        pocket.burned_total += burned;
        store::set_pocket(e, loan_id, &pocket);
        Self::burn_own(e, burned);

        event::Burned {
            loan_id,
            amount,
            burned,
        }
        .publish(e);
        burned
    }

    // ################## HOLDERS ##################

    /// Pays `holder` their share of everything released so far, by their
    /// sPLUSD balance at the snapshot, less what they already claimed.
    /// Returns what was paid.
    #[when_not_paused]
    pub fn claim(e: &Env, holder: Address, loan_id: u32) -> i128 {
        holder.require_auth();
        extend_instance(e);

        let mut pocket = store::pocket(e, loan_id);
        let paid = Self::claimable(e, holder.clone(), loan_id);
        if paid > 0 {
            let plusd = store::plusd(e);
            if !StellarAssetClient::new(e, &plusd).authorized(&holder) {
                panic_with_error!(e, PocketError::HolderNotAuthorized);
            }
            TokenClient::new(e, &plusd).transfer(&e.current_contract_address(), &holder, &paid);
            let claimed = store::claimed(e, loan_id, &holder);
            store::set_claimed(e, loan_id, &holder, claimed + paid);
            pocket.claimed_total += paid;
            store::set_pocket(e, loan_id, &pocket);
        }

        event::Claimed {
            loan_id,
            holder,
            paid,
        }
        .publish(e);
        paid
    }

    // ################## ADMIN ##################

    #[only_owner]
    pub fn set_reporters(e: &Env, staked_plusd: Address, loan_registry: Address, minter: Address) {
        extend_instance(e);
        Self::store_reporters(e, staked_plusd, loan_registry, minter);
    }

    // ################## VIEWS ##################

    /// What `claim` would pay `holder` now: `released_total ×
    /// balance_at(holder, snapshot) / supply_at_snapshot − claimed`.
    pub fn claimable(e: &Env, holder: Address, loan_id: u32) -> i128 {
        let pocket = store::pocket(e, loan_id);
        if pocket.supply_at_snapshot <= 0 {
            return 0;
        }
        let balance: i128 = e.invoke_contract(
            &store::reporters(e).staked_plusd,
            &Symbol::new(e, "balance_at"),
            vec![
                e,
                holder.clone().into_val(e),
                pocket.snapshot_ledger.into_val(e),
            ],
        );
        // 256-bit intermediate: released (7dp) × shares (7dp + offset) can
        // exceed i128.
        let entitled = I256::from_i128(e, pocket.released_total)
            .mul(&I256::from_i128(e, balance))
            .div(&I256::from_i128(e, pocket.supply_at_snapshot))
            .to_i128()
            .unwrap();
        (entitled - store::claimed(e, loan_id, &holder)).max(0)
    }

    pub fn pocket(e: &Env, loan_id: u32) -> PocketData {
        store::pocket(e, loan_id)
    }

    pub fn claimed(e: &Env, holder: Address, loan_id: u32) -> i128 {
        store::claimed(e, loan_id, &holder)
    }

    pub fn reporters(e: &Env) -> Reporters {
        store::reporters(e)
    }

    pub fn plusd(e: &Env) -> Address {
        store::plusd(e)
    }

    // ################## INTERNAL ##################

    fn store_reporters(e: &Env, staked_plusd: Address, loan_registry: Address, minter: Address) {
        let plusd: Address =
            e.invoke_contract(&staked_plusd, &Symbol::new(e, "query_asset"), vec![e]);
        store::set_plusd(e, &plusd);
        store::set_reporters(
            e,
            &Reporters {
                staked_plusd: staked_plusd.clone(),
                loan_registry: loan_registry.clone(),
                minter: minter.clone(),
            },
        );
        event::ReportersSet {
            staked_plusd,
            loan_registry,
            minter,
        }
        .publish(e);
    }

    fn burn_own(e: &Env, amount: i128) {
        if amount > 0 {
            TokenClient::new(e, &store::plusd(e)).burn(&e.current_contract_address(), &amount);
        }
    }
}

#[contractimpl(contracttrait)]
impl Ownable for Pocket {}

#[contractimpl(contracttrait)]
impl Pausable for Pocket {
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
impl Upgradeable for Pocket {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}
