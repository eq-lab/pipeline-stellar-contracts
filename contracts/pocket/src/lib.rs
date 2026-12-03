#![no_std]
//! Holds each defaulted loan's PLUSD from the day of default. The PLUSD is
//! owned by that day's sPLUSD holders, by snapshot: recoveries are released
//! to them to claim, write-downs are burned. It stays their first-loss
//! capital: a loss the vault cannot take, or a write-down beyond a younger
//! loan's pocket, is burned from the pockets holding PLUSD before anything
//! is left unabsorbed.
//!
//! So that the order of recoveries and write-downs does not change how much
//! of a loss the pockets take, a recovery first fills its loan's uncovered
//! part (the outstanding no PLUSD here backs), and the principal it frees is
//! reserved while younger defaults have uncovered parts (`exposure`). Which
//! older pocket pays a share of a younger write-down can still depend on the
//! order.
//! Principal once released is out of reach: a loss booked after it, like one
//! booked after a staker redeemed, falls on the vault, then the pockets
//! still holding PLUSD, then the unabsorbed total.
use soroban_sdk::{
    contract, contractimpl, panic_with_error, symbol_short,
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, Symbol, TryFromVal, Val, Vec, I256,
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
pub use storage::{CarvedOutLoan, PocketData, Reporters};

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
    /// * `loan_registry` - Burns from pockets on write-down, and reports the
    ///   loans' outstanding and status.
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
                reserved: 0,
                released_total: 0,
                released_principal: 0,
                burned_total: 0,
                claimed_total: 0,
            },
        );
        store::add_carved_out(e, loan_id, snapshot_ledger, amount);
        event::PocketOpened {
            loan_id,
            amount,
            snapshot_ledger,
            supply_at_snapshot,
        }
        .publish(e);
    }

    /// Books a recovery. `principal` first fills the loan's uncovered part
    /// (outstanding beyond `held`: what the vault could not cover at default,
    /// or what `cover` burned here for other losses), whose cash backs the
    /// PLUSD outside the vault. The rest frees as much of `held`: reserved
    /// up to `exposure`, released beyond it. The `interest`
    /// PLUSD the minter just minted here is released. Returns the principal
    /// freed, which `unrelease` must be given back. Reads the loan's
    /// outstanding, already net of `principal`, from the registry. Refused
    /// for a pocket without holders: nobody could claim it.
    pub fn release(e: &Env, loan_id: u32, principal: i128, interest: i128) -> i128 {
        store::reporters(e).minter.require_auth();
        extend_instance(e);
        require_non_negative(e, principal);
        require_non_negative(e, interest);

        let mut pocket = store::pocket(e, loan_id);
        if !pocket.has_holders() {
            panic_with_error!(e, PocketError::NoHolders);
        }
        let uncovered = (Self::outstanding(e, loan_id) + principal - pocket.held).max(0);
        let freed = (principal - uncovered).clamp(0, pocket.held);
        pocket.held -= freed;
        pocket.reserved += freed;
        pocket.released_total += interest;
        let released = Self::settle_reserved(e, loan_id, &mut pocket);
        store::set_pocket_writing_instance(e, loan_id, &pocket);

        event::Released {
            loan_id,
            principal,
            freed,
            released,
            reserved: pocket.reserved,
            interest,
        }
        .publish(e);
        freed
    }

    /// Reverses a `release`: `principal` (as `release` returned it) goes back
    /// to `held` out of the loan's repaid principal, released or reserved;
    /// what `cover` burned of it meanwhile stays burned. What is left is
    /// split again by today's `exposure`, reserved first, so it does not
    /// matter which recovery is reversed. The `interest` PLUSD is burned.
    /// Refused once any holder has claimed: entitlements are pro-rata of
    /// `released_total`, so shrinking it after a claim lets earlier claimers
    /// keep the excess and later claims take it from `held`.
    pub fn unrelease(e: &Env, loan_id: u32, principal: i128, interest: i128) {
        store::reporters(e).minter.require_auth();
        extend_instance(e);
        require_non_negative(e, principal);
        require_non_negative(e, interest);

        let mut pocket = store::pocket(e, loan_id);
        let repaid = pocket.released_principal + pocket.reserved;
        if interest > pocket.released_total - pocket.released_principal
            || principal > repaid + pocket.burned_total
        {
            panic_with_error!(e, PocketError::ExceedsReleased);
        }
        if pocket.claimed_total > 0 {
            panic_with_error!(e, PocketError::AlreadyClaimed);
        }
        let restored = principal.min(repaid);
        pocket.held += restored;
        pocket.released_total -= pocket.released_principal + interest;
        pocket.released_principal = 0;
        pocket.reserved = repaid - restored;
        let released = Self::settle_reserved(e, loan_id, &mut pocket);
        store::set_pocket(e, loan_id, &pocket);
        Self::burn_own(e, interest);

        event::Unreleased {
            loan_id,
            principal,
            restored,
            released,
            reserved: pocket.reserved,
            interest,
        }
        .publish(e);
    }

    /// Write-down: burns up to `amount` of the PLUSD the loan's pocket still
    /// holds (`held`, then `reserved`). The rest (the part of the loan the
    /// vault could not cover at default, or that `cover` burned for other
    /// losses) is covered by the pockets that held PLUSD when this one
    /// opened: see `cover`. The registry calls this, so older pockets are
    /// charged without `settle` first; reserved principal they no longer
    /// need can change which of them pays, not how much is covered.
    /// Returns `(burned, covered)`: what was burned from the loan's pocket,
    /// and from the older ones.
    pub fn burn(e: &Env, loan_id: u32, amount: i128) -> (i128, i128) {
        store::reporters(e).loan_registry.require_auth();
        extend_instance(e);
        require_non_negative(e, amount);

        let mut pocket = store::pocket(e, loan_id);
        let from_held = amount.min(pocket.held);
        let from_reserved = (amount - from_held).min(pocket.reserved);
        let burned = from_held + from_reserved;
        pocket.held -= from_held;
        pocket.reserved -= from_reserved;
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

    /// A loss the vault could not take (the minter's `absorb`). First
    /// settles every pocket (see `settle`), so the result does not depend on
    /// who called `settle` before. Then burns up to `amount` from the pockets
    /// holding PLUSD, pro rata to `held + reserved`: the share holders'
    /// first-loss capital, set aside for a loan. Returns what was burned; the
    /// minter books the rest as unabsorbed.
    pub fn cover(e: &Env, amount: i128) -> i128 {
        store::reporters(e).minter.require_auth();
        extend_instance(e);
        require_non_negative(e, amount);
        if amount > 0 {
            Self::settle_holding(e);
        }
        Self::cover_from(e, amount, e.ledger().sequence(), None)
    }

    // ################## HOLDERS ##################

    /// Pays `holder` their share of everything released so far, by their
    /// sPLUSD balance at the snapshot, less what they already claimed.
    /// Reserved principal is not released here: see `settle`. Returns what
    /// was paid.
    #[when_not_paused]
    pub fn claim(e: &Env, holder: Address, loan_id: u32) -> i128 {
        holder.require_auth();
        extend_instance(e);

        let mut pocket = store::pocket(e, loan_id);
        let paid = Self::claimable_from(e, &holder, loan_id, &pocket);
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

    /// Releases the loan's pocket's `reserved` beyond `exposure`, and stops
    /// tracking the closed loans among this one and those it reads. Anyone
    /// can call it; `cover` does it for every pocket first. Returns what was
    /// released.
    pub fn settle(e: &Env, loan_id: u32) -> i128 {
        extend_instance(e);
        let mut pocket = store::pocket(e, loan_id);
        let ledger = pocket.snapshot_ledger;
        let uncovered = Self::uncovered_from(e, ledger, true);
        let released = release_beyond(&mut pocket, exposure_in(&uncovered, loan_id, ledger));
        Self::save_settled(e, loan_id, &pocket, released);
        released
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
        Self::claimable_from(e, &holder, loan_id, &pocket)
    }

    /// What `settle` would release now: `reserved` beyond `exposure`.
    pub fn releasable(e: &Env, loan_id: u32) -> i128 {
        let mut pocket = store::pocket(e, loan_id);
        Self::settle_reserved(e, loan_id, &mut pocket)
    }

    /// The uncovered parts (outstanding beyond `held`) of the other
    /// carved-out loans whose pocket opened in the same ledger or later:
    /// their write-downs reach this pocket through `cover`, so it reserves
    /// its repaid principal up to this. Each older pocket reserves the whole
    /// of it, not a share. A younger recovery reversed after this pocket
    /// settled is not reserved for again.
    pub fn exposure(e: &Env, loan_id: u32) -> i128 {
        let pocket = store::pocket(e, loan_id);
        Self::exposure_of(e, loan_id, pocket.snapshot_ledger)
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

    /// The carved-out loans `exposure` reads. `settle` drops closed ones.
    pub fn carved_out(e: &Env) -> Vec<CarvedOutLoan> {
        store::carved_out(e)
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

    /// `released_total × balance_at(holder, snapshot) / supply_at_snapshot −
    /// claimed`, for the pocket as given.
    fn claimable_from(e: &Env, holder: &Address, loan_id: u32, pocket: &PocketData) -> i128 {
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
        let entitled = mul_div(e, pocket.released_total, balance, pocket.supply_at_snapshot);
        (entitled - store::claimed(e, loan_id, holder)).max(0)
    }

    /// Releases `reserved` beyond `exposure`, on the copy given (the caller
    /// saves it). Reads the registry only if something is reserved. Returns
    /// what it released.
    fn settle_reserved(e: &Env, loan_id: u32, pocket: &mut PocketData) -> i128 {
        if pocket.reserved == 0 {
            return 0;
        }
        let exposure = Self::exposure_of(e, loan_id, pocket.snapshot_ledger);
        release_beyond(pocket, exposure)
    }

    /// [`Self::settle_reserved`] for every pocket holding PLUSD, reading each
    /// carved-out loan's outstanding once.
    fn settle_holding(e: &Env) {
        let mut reserving: Vec<(u32, PocketData)> = Vec::new(e);
        let mut from = u32::MAX;
        for loan_id in store::holding(e).iter() {
            let pocket = store::pocket(e, loan_id);
            if pocket.reserved > 0 {
                from = from.min(pocket.snapshot_ledger);
                reserving.push_back((loan_id, pocket));
            }
        }
        if reserving.is_empty() {
            return;
        }
        let uncovered = Self::uncovered_from(e, from, false);
        for (loan_id, mut pocket) in reserving.iter() {
            let exposure = exposure_in(&uncovered, loan_id, pocket.snapshot_ledger);
            let released = release_beyond(&mut pocket, exposure);
            Self::save_settled(e, loan_id, &pocket, released);
        }
    }

    /// `exposure` of the pocket of `loan_id`, opened at `ledger`.
    fn exposure_of(e: &Env, loan_id: u32, ledger: u32) -> i128 {
        exposure_in(&Self::uncovered_from(e, ledger, false), loan_id, ledger)
    }

    /// `(loan_id, snapshot_ledger, uncovered)` of each carved-out loan whose
    /// pocket opened at `from` or later, uncovered being its outstanding
    /// beyond its pocket's `held`: one registry read per loan. With
    /// `prune_closed`, closed loans are left out and dropped from the list.
    fn uncovered_from(e: &Env, from: u32, prune_closed: bool) -> Vec<(u32, u32, i128)> {
        let listed = store::carved_out(e);
        let mut kept = Vec::new(e);
        let mut uncovered = Vec::new(e);
        for loan in listed.iter() {
            if loan.snapshot_ledger >= from {
                let outstanding = Self::outstanding(e, loan.loan_id);
                if prune_closed && outstanding == 0 && Self::loan_closed(e, loan.loan_id) {
                    continue;
                }
                let part = (outstanding - loan.held).max(0);
                uncovered.push_back((loan.loan_id, loan.snapshot_ledger, part));
            }
            kept.push_back(loan);
        }
        if kept.len() != listed.len() {
            store::set_carved_out(e, &kept);
        }
        uncovered
    }

    /// Saves a settled pocket and emits `Settled`, if it released anything.
    fn save_settled(e: &Env, loan_id: u32, pocket: &PocketData, released: i128) {
        if released > 0 {
            store::set_pocket(e, loan_id, pocket);
            event::Settled {
                loan_id,
                released,
                reserved: pocket.reserved,
            }
            .publish(e);
        }
    }

    /// Burns up to `amount` from the pockets opened by the end of `ledger`
    /// that still hold PLUSD, pro rata to `held + reserved`, each from its
    /// `reserved` first. Only those pockets held the share holders' capital
    /// when the loss arose: a pocket opened later was funded by stakers who
    /// joined after it, and they never pay for it. `for_loan` is the
    /// written-down loan (`None` for a loss of the vault). Returns what was
    /// burned.
    fn cover_from(e: &Env, amount: i128, ledger: u32, for_loan: Option<u32>) -> i128 {
        if amount <= 0 {
            return 0;
        }
        let mut charged: Vec<(u32, PocketData)> = Vec::new(e);
        let mut coverable_total: i128 = 0;
        for loan_id in store::holding(e).iter() {
            let pocket = store::pocket(e, loan_id);
            if pocket.snapshot_ledger <= ledger {
                coverable_total += pocket.coverable();
                charged.push_back((loan_id, pocket));
            }
        }
        let covered = amount.min(coverable_total);
        if covered == 0 {
            return 0;
        }

        // Each pocket takes its pro-rata share of what is left to burn; the
        // last one takes the rest exactly, and no share exceeds what it holds.
        let (mut to_burn, mut coverable_left) = (covered, coverable_total);
        for (loan_id, mut pocket) in charged.iter() {
            let coverable = pocket.coverable();
            let share = mul_div(e, to_burn, coverable, coverable_left);
            coverable_left -= coverable;
            to_burn -= share;
            if share == 0 {
                continue;
            }
            let from_reserved = share.min(pocket.reserved);
            pocket.reserved -= from_reserved;
            pocket.held -= share - from_reserved;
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

    // Cross-contract calls live in their own methods so they are easy to
    // stub or rewire when the counterpart contract changes. Neither is
    // called while the registry is calling here (`burn`): Soroban forbids
    // re-entry.

    /// `LoanRegistry.outstanding(loan_id)`.
    fn outstanding(e: &Env, loan_id: u32) -> i128 {
        let outstanding: u128 = e.invoke_contract(
            &store::reporters(e).loan_registry,
            &Symbol::new(e, "outstanding"),
            vec![e, loan_id.into_val(e)],
        );
        i128::try_from(outstanding)
            .unwrap_or_else(|_| panic_with_error!(e, PocketError::InvalidAmount))
    }

    /// Whether `LoanRegistry.status(loan_id)` is `Closed`: final, the loan
    /// can no longer be written down or have a repayment reversed. The
    /// status arrives as `["Closed"]` and is read by hand, so a variant
    /// added to the registry later reads as not closed instead of failing.
    fn loan_closed(e: &Env, loan_id: u32) -> bool {
        let status: Val = e.invoke_contract(
            &store::reporters(e).loan_registry,
            &Symbol::new(e, "status"),
            vec![e, loan_id.into_val(e)],
        );
        Vec::<Val>::try_from_val(e, &status)
            .ok()
            .and_then(|tag| tag.first())
            .and_then(|tag| Symbol::try_from_val(e, &tag).ok())
            .is_some_and(|tag| tag == symbol_short!("Closed"))
    }
}

/// What of `uncovered` (see [`Pocket::uncovered_from`]) can reach the pocket
/// of `loan_id`, opened at `ledger`: the other loans' whose pocket opened
/// then or later.
fn exposure_in(uncovered: &Vec<(u32, u32, i128)>, loan_id: u32, ledger: u32) -> i128 {
    uncovered
        .iter()
        .filter(|(other, opened, _)| *other != loan_id && *opened >= ledger)
        .map(|(_, _, part)| part)
        .sum()
}

/// Moves `reserved` beyond `exposure` to the holders. Returns what it moved.
fn release_beyond(pocket: &mut PocketData, exposure: i128) -> i128 {
    let released = (pocket.reserved - exposure).max(0);
    pocket.reserved -= released;
    pocket.released_total += released;
    pocket.released_principal += released;
    released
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
