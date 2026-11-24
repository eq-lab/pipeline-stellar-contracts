#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, vec, Address, BytesN, Env, IntoVal, String, Symbol,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::pausable::{self as pausable, Pausable};
use stellar_contract_utils::upgradeable::{self as upgradeable, Upgradeable};
use stellar_macros::{only_owner, when_not_paused};
use stellar_tokens::non_fungible::{Base, NonFungibleToken};
use ttl::extend_instance;

mod error;
mod event;
mod storage;
mod types;

pub use error::LoanRegistryError;
pub use types::{
    ClosureReason, EconomicsEpoch, ImmutableLoanData, LoanMoney, LoanStatus, MutableLoanData,
    RepaymentData,
};

use storage as store;

#[cfg(test)]
mod test;

/// Fixed-point scale for interest rates only (1 = 1e6). Money and
/// quantities are 7 decimals (the PLUSD / SAC scale), unrelated to this.
pub const ONE: u128 = 1_000_000;
/// Seconds in a (365.25-day) year, used to pro-rate interest.
pub const YEAR: u128 = 31_557_600;
/// Most epochs opened since a repayment for its reversal to still restore
/// the principal's interest: the reversal reads each of them, plus the
/// repayment's own. Past it the reversal restores none, and says so.
pub const MAX_RESTORE_EPOCHS: u32 = 32;
// The spec docs of `unrecord_payment` and `PaymentUnrecorded` state the number.
const _: () = assert!(MAX_RESTORE_EPOCHS == 32);

/// PLUSD amounts are `i128`; loan money here is `u128`.
fn to_i128(e: &Env, amount: u128) -> i128 {
    i128::try_from(amount)
        .unwrap_or_else(|_| panic_with_error!(e, LoanRegistryError::InvalidAmount))
}

#[contract]
pub struct LoanRegistry;

#[contractimpl]
impl LoanRegistry {
    /// Initializes the collection metadata, the contract owner, and the vault
    /// and pocket the registry reports defaults and write-downs to.
    ///
    /// # Arguments
    ///
    /// * `owner` - Account granted ownership (intended to be the access-manager).
    /// * `name` / `symbol` - NFT collection metadata.
    /// * `staked_plusd` / `pocket` - The sPLUSD vault and the pocket.
    pub fn __constructor(
        e: &Env,
        owner: Address,
        name: String,
        symbol: String,
        staked_plusd: Address,
        pocket: Address,
    ) {
        extend_instance(e);
        Base::set_metadata(e, String::from_str(e, ""), name, symbol);
        ownable::set_owner(e, &owner);
        store::set_staked_plusd(e, &staked_plusd);
        store::set_pocket(e, &pocket);
    }

    // ################## LOAN LIFECYCLE ##################

    /// Draws a new loan in `Approved` status: validates economics, records
    /// origination state (no epoch opened yet), and mints the soulbound loan
    /// token to the configured `capital_wallet`. Returns the new loan ID.
    #[only_owner]
    #[when_not_paused]
    pub fn draw_loan(e: &Env, metadata_uri: String, economics: ImmutableLoanData) -> u32 {
        extend_instance(e);
        if economics.original_senior_tranche + economics.original_equity_tranche
            != economics.original_facility_size
        {
            panic_with_error!(e, LoanRegistryError::InvalidTranches);
        }
        if economics.original_maturity_date <= economics.origination_date {
            panic_with_error!(e, LoanRegistryError::InvalidMaturityDate);
        }
        if economics.original_offtaker_price < economics.original_facility_size {
            panic_with_error!(e, LoanRegistryError::InvalidOfftakerPrice);
        }

        let capital_wallet = store::capital_wallet(e);

        let loan_id = store::next_loan_id(e);

        store::set_immutable(e, loan_id, &economics);
        store::set_mutable(
            e,
            loan_id,
            &MutableLoanData {
                next_economics_epochs_id: 0,
                next_repayment_id: 0,
                status: LoanStatus::Approved,
                current_maturity_timestamp: economics.original_maturity_date,
                current_rate: economics.senior_interest_rate,
                closure_reason: ClosureReason::None,
                metadata_uri: metadata_uri.clone(),
                disbursed: 0,
                repaid: 0,
                written_down: 0,
                carved_out: false,
                interest_adjustment: 0,
            },
        );

        Base::mint(e, &capital_wallet, loan_id);
        store::set_next_loan_id(e, loan_id + 1);

        event::LoanDrawn {
            loan_id,
            metadata_uri,
        }
        .publish(e);
        event::StatusUpdated {
            loan_id,
            new_status: LoanStatus::Approved,
        }
        .publish(e);
        loan_id
    }

    /// Updates a loan's off-chain-reported metadata and, within limits, its
    /// status. On `Approved`/`Default`, `status` must equal the current
    /// status (metadata-only update); on `Performing`/`WatchList`, `status`
    /// may only stay put or toggle between the two.
    #[only_owner]
    #[when_not_paused]
    pub fn update_mutable(e: &Env, loan_id: u32, status: LoanStatus, metadata_uri: String) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status == LoanStatus::Closed {
            panic_with_error!(e, LoanRegistryError::AlreadyClosed);
        }

        let current = mutable.status.clone();
        let allowed = match current {
            LoanStatus::Approved | LoanStatus::Default => status == current,
            _ => status == LoanStatus::Performing || status == LoanStatus::WatchList,
        };
        if !allowed {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }

        let changed = status != current;
        mutable.metadata_uri = metadata_uri;
        mutable.status = status.clone();
        store::set_mutable(e, loan_id, &mutable);

        if changed {
            event::StatusUpdated {
                loan_id,
                new_status: status,
            }
            .publish(e);
        }
    }

    /// Draws `amount` against the senior tranche. The first call on a loan
    /// opens interest epoch 0 and moves it `Approved` -> `Performing`;
    /// subsequent calls close and reopen the current epoch.
    #[when_not_paused]
    pub fn disburse(e: &Env, loan_id: u32, amount: u128) {
        let minter = store::minter(e);
        minter.require_auth();
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        if amount == 0 {
            panic_with_error!(e, LoanRegistryError::InvalidAmount);
        }

        let mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Approved,
            &LoanStatus::WatchList,
        );
        if mutable.carved_out {
            panic_with_error!(e, LoanRegistryError::CarvedOut);
        }

        if mutable.disbursed + amount > store::get_immutable(e, loan_id).original_senior_tranche {
            panic_with_error!(e, LoanRegistryError::DisbursementExceedsTranche);
        }

        let is_first = store::advance_epoch(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        mutable.disbursed += amount;
        if is_first {
            mutable.status = LoanStatus::Performing;
        }
        store::set_mutable(e, loan_id, &mutable);
        store::increase_outstanding_total(e, amount);

        let outstanding = store::outstanding(e, loan_id);
        event::Disbursed {
            loan_id,
            amount,
            outstanding,
        }
        .publish(e);
        if is_first {
            event::StatusUpdated {
                loan_id,
                new_status: LoanStatus::Performing,
            }
            .publish(e);
        }
    }

    /// Reverses `amount` of disbursed principal. Status is unchanged. Refused
    /// once the loan is carved out: the pocket may hold PLUSD for the outstanding
    /// at default, which could then never be released or burned.
    #[when_not_paused]
    pub fn undisburse(e: &Env, loan_id: u32, amount: u128) {
        let minter = store::minter(e);
        minter.require_auth();
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        if amount == 0 {
            panic_with_error!(e, LoanRegistryError::InvalidAmount);
        }

        let mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Performing,
            &LoanStatus::Default,
        );
        if mutable.carved_out {
            panic_with_error!(e, LoanRegistryError::CarvedOut);
        }

        if amount > store::outstanding(e, loan_id) {
            panic_with_error!(e, LoanRegistryError::AmountExceedsOutstanding);
        }

        store::advance_epoch(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        mutable.disbursed -= amount;
        store::set_mutable(e, loan_id, &mutable);
        store::decrease_outstanding_total(e, amount);

        let outstanding = store::outstanding(e, loan_id);
        event::Undisbursed {
            loan_id,
            amount,
            outstanding,
        }
        .publish(e);
    }

    /// Records a repayment against a loan (recoveries included, on
    /// `Default`), capitalizing interest accrued so far. Returns the
    /// repayment ID and whether the repayment goes to the loan's pocket
    /// (see `pays_to_pocket`); the minter books it accordingly.
    #[when_not_paused]
    pub fn record_payment(e: &Env, loan_id: u32, repayment: RepaymentData) -> (u32, bool) {
        let minter = store::minter(e);
        minter.require_auth();
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Performing,
            &LoanStatus::Default,
        );
        Self::validate_repayment(e, loan_id, &mutable, &repayment);

        store::advance_epoch(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        mutable.repaid += repayment.senior_principal_repaid;

        let repayment_id = mutable.next_repayment_id;
        let to_pocket = Self::pays_to_pocket(e, loan_id, &mutable);
        mutable.next_repayment_id += 1;
        store::set_mutable(e, loan_id, &mutable);
        store::decrease_outstanding_total(e, repayment.senior_principal_repaid);

        let mut cumulative = store::get_cumulative_repayment(e, loan_id);
        cumulative.offtaker_received += repayment.offtaker_received;
        cumulative.equity_distributed += repayment.equity_distributed;
        cumulative.senior_interest += repayment.senior_interest;
        cumulative.mgmt_fee += repayment.mgmt_fee;
        cumulative.perf_fee += repayment.perf_fee;
        cumulative.oet_alloc += repayment.oet_alloc;
        store::set_cumulative_repayment(e, loan_id, &cumulative);
        store::set_repayment(e, loan_id, repayment_id, &repayment);
        // Only a principal reversal restores interest from it.
        if repayment.senior_principal_repaid > 0 {
            store::set_repayment_epoch(e, loan_id, repayment_id, mutable.open_epoch_id());
        }

        let outstanding = store::outstanding(e, loan_id);
        event::PaymentRecorded {
            loan_id,
            repayment_id,
            repayment,
            outstanding,
        }
        .publish(e);
        (repayment_id, to_pocket)
    }

    /// Reverses a previously recorded repayment (once only), as if it had
    /// never been booked: the reversed principal is owed again, and so is the
    /// interest it would have accrued since the repayment. Returns the
    /// reversed [`RepaymentData`].
    ///
    /// The interest is not restored (the event's `interest_restored` is
    /// `None`) for a repayment recorded by an earlier contract version, or
    /// when more than 32 epochs have opened since it; the risk council then
    /// adds it with `adjust_interest`. The reversal itself always goes
    /// through.
    #[when_not_paused]
    pub fn unrecord_payment(e: &Env, loan_id: u32, id: u32) -> RepaymentData {
        let minter = store::minter(e);
        minter.require_auth();
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Performing,
            &LoanStatus::Default,
        );

        if store::is_reversed(e, loan_id, id) {
            panic_with_error!(e, LoanRegistryError::RepaymentAlreadyReversed);
        }
        let repayment = store::get_repayment(e, loan_id, id);
        store::set_reversed(e, loan_id, id);

        store::advance_epoch(e, loan_id);

        let interest_restored =
            store::restore_reversed_interest(e, loan_id, id, repayment.senior_principal_repaid);

        let mut mutable = store::get_mutable(e, loan_id);
        mutable.repaid -= repayment.senior_principal_repaid;
        store::set_mutable(e, loan_id, &mutable);
        store::increase_outstanding_total(e, repayment.senior_principal_repaid);

        let mut cumulative = store::get_cumulative_repayment(e, loan_id);
        cumulative.offtaker_received -= repayment.offtaker_received;
        cumulative.equity_distributed -= repayment.equity_distributed;
        cumulative.senior_interest -= repayment.senior_interest;
        cumulative.mgmt_fee -= repayment.mgmt_fee;
        cumulative.perf_fee -= repayment.perf_fee;
        cumulative.oet_alloc -= repayment.oet_alloc;
        store::set_cumulative_repayment(e, loan_id, &cumulative);

        let outstanding = store::outstanding(e, loan_id);
        event::PaymentUnrecorded {
            loan_id,
            repayment_id: id,
            repayment: repayment.clone(),
            outstanding,
            interest_restored,
        }
        .publish(e);
        repayment
    }

    /// Rolls a matured, non-defaulted loan onto new terms. Status is
    /// unchanged.
    #[only_owner]
    #[when_not_paused]
    pub fn rollover(e: &Env, loan_id: u32, new_rate: u32, new_maturity_timestamp: u64) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Performing,
            &LoanStatus::WatchList,
        );
        if mutable.current_maturity_timestamp > e.ledger().timestamp() {
            panic_with_error!(e, LoanRegistryError::NotMatured);
        }

        store::set_terms(e, loan_id, new_rate, new_maturity_timestamp);

        event::LoanRolledOver {
            loan_id,
            new_rate,
            new_maturity_timestamp,
        }
        .publish(e);
    }

    /// Amends a non-closed loan's rate and maturity. Status is unchanged;
    /// allowed even while `Approved` (before any epoch exists) or `Default`.
    #[only_owner]
    #[when_not_paused]
    pub fn amend_economics(e: &Env, loan_id: u32, new_rate: u32, new_maturity_timestamp: u64) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mutable = store::get_mutable(e, loan_id);
        if mutable.status == LoanStatus::Closed {
            panic_with_error!(e, LoanRegistryError::AlreadyClosed);
        }

        store::set_terms(e, loan_id, new_rate, new_maturity_timestamp);

        event::EconomicsAmended {
            loan_id,
            new_rate,
            new_maturity_timestamp,
        }
        .publish(e);
    }

    /// Moves a `Performing`/`WatchList` loan into `Default`. The first time
    /// only, carves the loan's outstanding out of the vault into its pocket
    /// (owned by the share holders at the end of this ledger). What the vault
    /// cannot cover is not a loss yet (it may still be recovered): it counts
    /// only if written down (see `write_down`). A cured loan defaulted again
    /// keeps its original pocket, unless that pocket has no holders (it
    /// opened while no shares existed): then the vault has been taking the
    /// loan's interest since the cure, and the loan is carved out again.
    #[only_owner]
    #[when_not_paused]
    pub fn set_default(e: &Env, loan_id: u32) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Performing,
            &LoanStatus::WatchList,
        );

        let outstanding = store::outstanding(e, loan_id);
        let carve = !Self::pays_to_pocket(e, loan_id, &mutable);
        mutable.status = LoanStatus::Default;
        mutable.carved_out = true;
        store::set_mutable(e, loan_id, &mutable);

        let moved = if carve {
            Self::carve_out(e, loan_id, outstanding)
        } else {
            0
        };

        event::StatusUpdated {
            loan_id,
            new_status: LoanStatus::Default,
        }
        .publish(e);
        event::LoanDefaulted {
            loan_id,
            outstanding,
            moved,
        }
        .publish(e);
    }

    /// Writes down `amount` of a defaulted loan's outstanding balance,
    /// burning it from the loan's pocket. What the pocket does not hold (the
    /// vault could not cover it at default) is burned from the pockets that
    /// held PLUSD when this one opened; only what they cannot cover either
    /// is added to `unabsorbed_total`. No cash moves.
    #[only_owner]
    #[when_not_paused]
    pub fn write_down(e: &Env, loan_id: u32, amount: u128) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mutable = store::get_mutable(e, loan_id);
        if mutable.status != LoanStatus::Default {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }
        if amount == 0 {
            panic_with_error!(e, LoanRegistryError::InvalidAmount);
        }
        if amount > store::outstanding(e, loan_id) {
            panic_with_error!(e, LoanRegistryError::AmountExceedsOutstanding);
        }

        store::advance_epoch(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        mutable.written_down += amount;
        store::set_mutable(e, loan_id, &mutable);
        store::decrease_outstanding_total(e, amount);

        let (burned, covered) = Self::pocket_burn(e, loan_id, amount);
        let unabsorbed = amount - burned - covered;
        store::increase_unabsorbed_total(e, unabsorbed);

        let outstanding = store::outstanding(e, loan_id);
        event::LoanWrittenDown {
            loan_id,
            amount,
            outstanding,
            burned,
            covered,
            unabsorbed,
        }
        .publish(e);
    }

    /// Adds a signed adjustment (a waiver is negative) to a loan's accrued
    /// interest.
    #[only_owner]
    #[when_not_paused]
    pub fn adjust_interest(e: &Env, loan_id: u32, delta: i128, reason_hash: BytesN<32>) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Performing,
            &LoanStatus::Default,
        );

        mutable.interest_adjustment += delta;
        store::set_mutable(e, loan_id, &mutable);

        event::InterestAdjusted {
            loan_id,
            delta,
            reason_hash,
        }
        .publish(e);
    }

    /// Cures a defaulted loan back to `WatchList`. The pocket stays open:
    /// every later repayment of this loan still goes to it, unless it has no
    /// holders (see `pays_to_pocket`).
    #[only_owner]
    #[when_not_paused]
    pub fn cure(e: &Env, loan_id: u32) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status != LoanStatus::Default {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }

        mutable.status = LoanStatus::WatchList;
        store::set_mutable(e, loan_id, &mutable);

        event::StatusUpdated {
            loan_id,
            new_status: LoanStatus::WatchList,
        }
        .publish(e);
    }

    /// Closes a performing (or never-disbursed) loan. `Cancelled` requires
    /// net disbursed to be zero; `ScheduledMaturity`/`EarlyRepayment` require
    /// outstanding to be zero. Any residual accrued interest up to
    /// `max_residual` is waived.
    #[only_owner]
    #[when_not_paused]
    pub fn close_loan(e: &Env, loan_id: u32, reason: ClosureReason) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        Self::require_status_range(
            e,
            &mutable.status,
            &LoanStatus::Approved,
            &LoanStatus::WatchList,
        );

        match reason {
            ClosureReason::Cancelled => {
                if mutable.disbursed != 0 {
                    panic_with_error!(e, LoanRegistryError::OutstandingNotZero);
                }
            }
            ClosureReason::ScheduledMaturity | ClosureReason::EarlyRepayment => {
                if store::outstanding(e, loan_id) != 0 {
                    panic_with_error!(e, LoanRegistryError::OutstandingNotZero);
                }
            }
            ClosureReason::None | ClosureReason::Default | ClosureReason::OtherWriteDown => {
                panic_with_error!(e, LoanRegistryError::InvalidClosureReason);
            }
        }

        let waived = store::accrued_interest(e, loan_id);
        if waived > store::max_residual(e) {
            panic_with_error!(e, LoanRegistryError::ResidualExceedsMax);
        }
        let paid = store::get_cumulative_repayment(e, loan_id).senior_interest;

        mutable.status = LoanStatus::Closed;
        mutable.closure_reason = reason.clone();
        store::set_mutable(e, loan_id, &mutable);

        event::StatusUpdated {
            loan_id,
            new_status: LoanStatus::Closed,
        }
        .publish(e);
        event::InterestSettled {
            loan_id,
            accrued: paid + waived,
            paid,
            waived,
        }
        .publish(e);
        event::LoanClosed { loan_id, reason }.publish(e);
    }

    /// Closes a defaulted loan once its outstanding balance has been brought
    /// to zero, waiving any residual interest.
    #[only_owner]
    #[when_not_paused]
    pub fn close_defaulted(e: &Env, loan_id: u32, reason: ClosureReason) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status != LoanStatus::Default {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }
        if !matches!(
            reason,
            ClosureReason::Default | ClosureReason::OtherWriteDown
        ) {
            panic_with_error!(e, LoanRegistryError::InvalidClosureReason);
        }
        if store::outstanding(e, loan_id) != 0 {
            panic_with_error!(e, LoanRegistryError::OutstandingNotZero);
        }

        let waived = store::accrued_interest(e, loan_id);
        let paid = store::get_cumulative_repayment(e, loan_id).senior_interest;

        mutable.status = LoanStatus::Closed;
        mutable.closure_reason = reason.clone();
        store::set_mutable(e, loan_id, &mutable);

        event::StatusUpdated {
            loan_id,
            new_status: LoanStatus::Closed,
        }
        .publish(e);
        event::InterestSettled {
            loan_id,
            accrued: paid + waived,
            paid,
            waived,
        }
        .publish(e);
        event::LoanClosed { loan_id, reason }.publish(e);
    }

    // ################## ADMIN CONFIG ##################

    #[only_owner]
    pub fn set_minter(e: &Env, new_minter: Address) {
        extend_instance(e);
        store::set_minter(e, &new_minter);
        event::MinterSet { minter: new_minter }.publish(e);
    }

    #[only_owner]
    pub fn set_capital_wallet(e: &Env, new_capital_wallet: Address) {
        extend_instance(e);
        store::set_capital_wallet(e, &new_capital_wallet);
        event::CapitalWalletSet {
            capital_wallet: new_capital_wallet,
        }
        .publish(e);
    }

    #[only_owner]
    pub fn set_max_fee_bps(e: &Env, new_max_fee_bps: u32) {
        extend_instance(e);
        store::set_max_fee_bps(e, new_max_fee_bps);
        event::MaxFeeBpsSet {
            max_fee_bps: new_max_fee_bps,
        }
        .publish(e);
    }

    #[only_owner]
    pub fn set_max_residual(e: &Env, new_max_residual: u128) {
        extend_instance(e);
        store::set_max_residual(e, new_max_residual);
        event::MaxResidualSet {
            max_residual: new_max_residual,
        }
        .publish(e);
    }

    // ################## VIEWS ##################

    pub fn next_loan_id(e: &Env) -> u32 {
        store::next_loan_id(e)
    }

    pub fn immutable_loan_data(e: &Env, loan_id: u32) -> ImmutableLoanData {
        store::get_immutable(e, loan_id)
    }

    pub fn mutable_loan_data(e: &Env, loan_id: u32) -> MutableLoanData {
        store::get_mutable(e, loan_id)
    }

    pub fn cumulative_repayment_data(e: &Env, loan_id: u32) -> RepaymentData {
        let repaid = store::get_mutable(e, loan_id).repaid;
        let totals = store::get_cumulative_repayment(e, loan_id);
        RepaymentData {
            offtaker_received: totals.offtaker_received,
            senior_principal_repaid: repaid,
            senior_interest: totals.senior_interest,
            equity_distributed: totals.equity_distributed,
            mgmt_fee: totals.mgmt_fee,
            perf_fee: totals.perf_fee,
            oet_alloc: totals.oet_alloc,
        }
    }

    pub fn repayment_data(e: &Env, loan_id: u32, repayment_id: u32) -> RepaymentData {
        store::get_repayment(e, loan_id, repayment_id)
    }

    pub fn is_repayment_reversed(e: &Env, loan_id: u32, repayment_id: u32) -> bool {
        store::is_reversed(e, loan_id, repayment_id)
    }

    pub fn economics_epoch(e: &Env, loan_id: u32, epoch_id: u32) -> EconomicsEpoch {
        store::get_epoch(e, loan_id, epoch_id)
    }

    pub fn status(e: &Env, loan_id: u32) -> LoanStatus {
        store::get_mutable(e, loan_id).status
    }

    pub fn outstanding(e: &Env, loan_id: u32) -> u128 {
        store::ensure_loan_exists(e, loan_id);
        store::outstanding(e, loan_id)
    }

    /// Total senior interest currently owed on the loan. Zero on `Approved`
    /// and `Closed`.
    pub fn accrued_interest(e: &Env, loan_id: u32) -> u128 {
        store::ensure_loan_exists(e, loan_id);
        store::accrued_interest(e, loan_id)
    }

    pub fn loan_money(e: &Env, loan_id: u32) -> LoanMoney {
        store::ensure_loan_exists(e, loan_id);
        let mutable = store::get_mutable(e, loan_id);
        LoanMoney {
            disbursed: mutable.disbursed,
            repaid: mutable.repaid,
            written_down: mutable.written_down,
            outstanding: store::outstanding(e, loan_id),
            accrued_interest: store::accrued_interest(e, loan_id),
            carved_out: mutable.carved_out,
        }
    }

    pub fn outstanding_total(e: &Env) -> u128 {
        store::outstanding_total(e)
    }

    pub fn unabsorbed_total(e: &Env) -> u128 {
        store::unabsorbed_total(e)
    }

    pub fn minter(e: &Env) -> Address {
        store::minter(e)
    }

    pub fn capital_wallet(e: &Env) -> Address {
        store::capital_wallet(e)
    }

    pub fn staked_plusd(e: &Env) -> Address {
        store::staked_plusd(e)
    }

    pub fn pocket(e: &Env) -> Address {
        store::pocket(e)
    }

    pub fn max_fee_bps(e: &Env) -> u32 {
        store::max_fee_bps(e)
    }

    pub fn max_residual(e: &Env) -> u128 {
        store::max_residual(e)
    }

    // ################## INTERNAL ##################

    // Cross-contract calls live in their own methods so they are easy to stub
    // or rewire when the counterpart contract changes.

    /// `sPLUSD.carve_out(caller, loan_id, amount) -> moved`: moves up to
    /// `amount` of the vault's PLUSD into the loan's pocket and opens it.
    fn carve_out(e: &Env, loan_id: u32, amount: u128) -> u128 {
        let moved: i128 = e.invoke_contract(
            &store::staked_plusd(e),
            &Symbol::new(e, "carve_out"),
            vec![
                e,
                e.current_contract_address().into_val(e),
                loan_id.into_val(e),
                to_i128(e, amount).into_val(e),
            ],
        );
        Self::reported_within(e, moved, amount)
    }

    /// Whether the loan's repayments go to its pocket: it is carved out and
    /// its pocket has holders. A pocket that opened while no shares existed
    /// has nobody to release to, so the loan is repaid like a live one (its
    /// interest is vault yield) and `set_default` carves it out again.
    fn pays_to_pocket(e: &Env, loan_id: u32, mutable: &MutableLoanData) -> bool {
        mutable.carved_out && Self::pocket_has_holders(e, loan_id)
    }

    /// `Pocket.has_holders(loan_id)`: false if the loan's pocket opened with
    /// no shares outstanding.
    fn pocket_has_holders(e: &Env, loan_id: u32) -> bool {
        e.invoke_contract(
            &store::pocket(e),
            &Symbol::new(e, "has_holders"),
            vec![e, loan_id.into_val(e)],
        )
    }

    /// `Pocket.burn(loan_id, amount) -> (burned, covered)`: burns up to
    /// `amount` from the loan's pocket (`burned`), then the rest from the
    /// older pockets still holding PLUSD (`covered`).
    fn pocket_burn(e: &Env, loan_id: u32, amount: u128) -> (u128, u128) {
        let (burned, covered): (i128, i128) = e.invoke_contract(
            &store::pocket(e),
            &Symbol::new(e, "burn"),
            vec![e, loan_id.into_val(e), to_i128(e, amount).into_val(e)],
        );
        let burned = Self::reported_within(e, burned, amount);
        let covered = Self::reported_within(e, covered, amount - burned);
        (burned, covered)
    }

    /// A counterpart's reported amount, checked to lie in `0..=requested`.
    fn reported_within(e: &Env, reported: i128, requested: u128) -> u128 {
        match u128::try_from(reported) {
            Ok(v) if v <= requested => v,
            _ => panic_with_error!(e, LoanRegistryError::CounterpartOverreported),
        }
    }

    fn require_status_range(e: &Env, status: &LoanStatus, min: &LoanStatus, max: &LoanStatus) {
        if status.rank() < min.rank() || status.rank() > max.rank() {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }
    }

    /// Allocations must sum to exactly the off-taker amount; on `Default`,
    /// fees and equity distribution must be zero (recoveries only); senior
    /// interest must stay within the accrued maximum; fees must stay within
    /// `max_fee_bps` of this repayment's interest + fees; cumulative
    /// repaid + written-down must stay within cumulative disbursed; and
    /// cumulative off-taker receipts must stay within the original off-taker
    /// price.
    fn validate_repayment(e: &Env, loan_id: u32, mutable: &MutableLoanData, r: &RepaymentData) {
        let repayment_sum = r
            .senior_principal_repaid
            .saturating_add(r.senior_interest)
            .saturating_add(r.equity_distributed)
            .saturating_add(r.mgmt_fee)
            .saturating_add(r.perf_fee)
            .saturating_add(r.oet_alloc);
        if repayment_sum != r.offtaker_received {
            panic_with_error!(e, LoanRegistryError::WrongRepaymentData);
        }

        if mutable.status == LoanStatus::Default
            && (r.mgmt_fee != 0 || r.perf_fee != 0 || r.oet_alloc != 0 || r.equity_distributed != 0)
        {
            panic_with_error!(e, LoanRegistryError::NonZeroOnDefault);
        }

        let max_senior_interest = store::accrued_interest(e, loan_id);
        if r.senior_interest > max_senior_interest {
            panic_with_error!(e, LoanRegistryError::InterestExceedsMax);
        }

        let fee_cap = (r.senior_interest + r.mgmt_fee + r.perf_fee)
            * u128::from(store::max_fee_bps(e))
            / 10_000;
        if r.mgmt_fee + r.perf_fee + r.oet_alloc > fee_cap {
            panic_with_error!(e, LoanRegistryError::FeesExceedCap);
        }

        if mutable.repaid + r.senior_principal_repaid + mutable.written_down > mutable.disbursed {
            panic_with_error!(e, LoanRegistryError::RepaidExceedsDisbursed);
        }

        let cumulative = store::get_cumulative_repayment(e, loan_id);
        let cumulative_offtaker = cumulative
            .offtaker_received
            .saturating_add(r.offtaker_received);
        if cumulative_offtaker > store::get_immutable(e, loan_id).original_offtaker_price {
            panic_with_error!(e, LoanRegistryError::OfftakerExceedsPrice);
        }
    }
}

// ################## SOULBOUND TOKEN ##################

// Read/query methods keep their `Base` defaults; `token_uri` is overridden to
// return each loan's metadata URI, and every transfer/approval path is blocked.
#[contractimpl(contracttrait)]
impl NonFungibleToken for LoanRegistry {
    type ContractType = Base;

    fn token_uri(e: &Env, token_id: u32) -> String {
        store::get_mutable(e, token_id).metadata_uri
    }

    fn transfer(e: &Env, _from: Address, _to: Address, _token_id: u32) {
        panic_with_error!(e, LoanRegistryError::NonTransferable);
    }

    fn transfer_from(e: &Env, _spender: Address, _from: Address, _to: Address, _token_id: u32) {
        panic_with_error!(e, LoanRegistryError::NonTransferable);
    }

    fn approve(
        e: &Env,
        _approver: Address,
        _approved: Address,
        _token_id: u32,
        _live_until_ledger: u32,
    ) {
        panic_with_error!(e, LoanRegistryError::NonTransferable);
    }

    fn approve_for_all(e: &Env, _owner: Address, _operator: Address, _live_until_ledger: u32) {
        panic_with_error!(e, LoanRegistryError::NonTransferable);
    }
}

// ################## ADMIN TRAITS ##################

#[contractimpl(contracttrait)]
impl Ownable for LoanRegistry {}

#[contractimpl(contracttrait)]
impl Pausable for LoanRegistry {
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
impl Upgradeable for LoanRegistry {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}
