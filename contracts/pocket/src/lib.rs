#![no_std]
//! Holds each defaulted loan's PLUSD from the day of default. The PLUSD is
//! owned by that day's sPLUSD holders, by snapshot: recoveries are released
//! to them to claim, write-downs are burned. It stays their first-loss
//! capital: a loss the vault cannot take, or a write-down beyond a younger
//! loan's pocket, is burned from the pockets holding PLUSD before anything
//! is left unabsorbed.
use soroban_sdk::{
    contract, contractimpl, panic_with_error,
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, Symbol, Vec, I256,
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
    /// * `staked_plusd` - The sPLUSD vault: opens pockets, and its share
    ///   balances at each carve-out decide the claims. Its underlying asset is
    ///   taken as PLUSD.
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
    /// back into it mid-`carve_out`: Soroban forbids re-entry). With a zero
    /// supply it must be empty: it has no holders (see `has_holders`), but
    /// still takes part in write-downs. Such a pocket never holds or releases
    /// PLUSD, so a re-default of the loan replaces it.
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
        if store::try_pocket(e, loan_id).is_some_and(|p| p.has_holders()) {
            panic_with_error!(e, PocketError::PocketExists);
        }
        if supply_at_snapshot == 0 && amount > 0 {
            panic_with_error!(e, PocketError::NoHolders);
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
    /// principal released, which `unrelease` must be given back. Refused for
    /// a pocket without holders: nobody could claim it.
    pub fn release(e: &Env, loan_id: u32, principal: i128, interest: i128) -> i128 {
        store::reporters(e).minter.require_auth();
        extend_instance(e);
        require_non_negative(e, principal);
        require_non_negative(e, interest);

        let mut pocket = store::pocket(e, loan_id);
        if !pocket.has_holders() {
            panic_with_error!(e, PocketError::NoHolders);
        }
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

    /// Write-down: burns up to `amount` of the PLUSD the loan's pocket still
    /// holds. The rest (the part of the loan the vault could not cover at
    /// default, or already released) is covered by the pockets that held
    /// PLUSD when this one opened: see `cover`. Returns `(burned, covered)`:
    /// what was burned from the loan's pocket, and from the older ones.
    pub fn burn(e: &Env, loan_id: u32, amount: i128) -> (i128, i128) {
        store::reporters(e).loan_registry.require_auth();
        extend_instance(e);
        require_non_negative(e, amount);

        let mut pocket = store::pocket(e, loan_id);
        let burned = amount.min(pocket.held);
        pocket.held -= burned;
        pocket.burned_total += burned;
        store::set_pocket(e, loan_id, &pocket);
        Self::burn_own(e, burned);
        let covered = Self::cover_from(e, amount - burned, pocket.snapshot_ledger, Some(loan_id));

        event::Burned {
            loan_id,
            amount,
            burned,
            covered,
        }
        .publish(e);
        (burned, covered)
    }

    /// A loss the vault could not take (the minter's `absorb`): burns up to
    /// `amount` from the pockets holding PLUSD, pro rata to what each holds.
    /// That PLUSD is the share holders' first-loss capital, set aside for a
    /// loan. Returns what was burned; the minter books the rest as
    /// unabsorbed.
    pub fn cover(e: &Env, amount: i128) -> i128 {
        store::reporters(e).minter.require_auth();
        extend_instance(e);
        require_non_negative(e, amount);
        Self::cover_from(e, amount, e.ledger().sequence(), None)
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
        if !pocket.has_holders() {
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

    /// Whether anyone can claim from the loan's pocket: false if it opened
    /// with no shares outstanding. The loan registry then has the loan
    /// repaid like a live one instead of releasing to the pocket, and carves
    /// it out again if it re-defaults. Fails with `NoPocket` if the loan has
    /// no pocket.
    pub fn has_holders(e: &Env, loan_id: u32) -> bool {
        store::pocket(e, loan_id).has_holders()
    }

    pub fn claimed(e: &Env, holder: Address, loan_id: u32) -> i128 {
        store::claimed(e, loan_id, &holder)
    }

    /// The loans whose pocket holds PLUSD, which `cover` burns from.
    pub fn holding(e: &Env) -> Vec<u32> {
        store::holding(e)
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

    /// Burns up to `amount` from the pockets opened by the end of `ledger`
    /// that still hold PLUSD, pro rata to `held`. Only those pockets held the
    /// share holders' capital when the loss arose: a pocket opened later was
    /// funded by stakers who joined after it, and they never pay for it.
    /// `for_loan` is the written-down loan (`None` for a loss of the vault).
    /// Returns what was burned.
    fn cover_from(e: &Env, amount: i128, ledger: u32, for_loan: Option<u32>) -> i128 {
        if amount <= 0 {
            return 0;
        }
        let mut charged: Vec<(u32, PocketData)> = Vec::new(e);
        let mut held_total: i128 = 0;
        for loan_id in store::holding(e).iter() {
            let pocket = store::pocket(e, loan_id);
            if pocket.snapshot_ledger <= ledger {
                held_total += pocket.held;
                charged.push_back((loan_id, pocket));
            }
        }
        let covered = amount.min(held_total);
        if covered == 0 {
            return 0;
        }

        // Each pocket takes its pro-rata share of what is left to burn; the
        // last one takes the rest exactly, and no share exceeds `held`.
        let (mut to_burn, mut held_left) = (covered, held_total);
        for (loan_id, mut pocket) in charged.iter() {
            let share = mul_div(e, to_burn, pocket.held, held_left);
            held_left -= pocket.held;
            to_burn -= share;
            if share == 0 {
                continue;
            }
            pocket.held -= share;
            pocket.burned_total += share;
            store::set_pocket(e, loan_id, &pocket);
            event::Covered {
                loan_id,
                for_loan,
                burned: share,
            }
            .publish(e);
        }
        Self::burn_own(e, covered);
        covered
    }
}

/// `a × b / c`, rounded down, through a 256-bit intermediate.
fn mul_div(e: &Env, a: i128, b: i128, c: i128) -> i128 {
    I256::from_i128(e, a)
        .mul(&I256::from_i128(e, b))
        .div(&I256::from_i128(e, c))
        .to_i128()
        .unwrap()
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
