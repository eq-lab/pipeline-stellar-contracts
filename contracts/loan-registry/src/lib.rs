#![no_std]
use soroban_sdk::{contract, contractimpl, panic_with_error, Address, BytesN, Env, String};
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
    ClosureReason, EconomicsEpoch, ImmutableLoanData, LoanStatus, LocationType, LocationUpdate,
    MutableLoanData, RepaymentData,
};

use storage as store;

#[cfg(test)]
mod test;

/// Fixed-point scale for monetary amounts and rates (1 = 1e6).
pub const ONE: u128 = 1_000_000;
/// Seconds in a (365.25-day) year, used to pro-rate interest.
pub const YEAR: u128 = 31_557_600;

#[contract]
pub struct LoanRegistry;

#[contractimpl]
impl LoanRegistry {
    /// Initializes the collection metadata and sets the contract owner.
    ///
    /// # Arguments
    ///
    /// * `owner` - Account granted ownership (intended to be the access-manager).
    /// * `name` / `symbol` - NFT collection metadata.
    pub fn __constructor(e: &Env, owner: Address, name: String, symbol: String) {
        extend_instance(e);
        Base::set_metadata(e, String::from_str(e, ""), name, symbol);
        ownable::set_owner(e, &owner);
    }

    // ################## LOAN LIFECYCLE ##################

    /// Draws a new loan: validates economics, records origination state, opens
    /// the first interest epoch, and mints the soulbound loan token to `to`.
    /// Returns the new loan ID.
    #[only_owner]
    #[when_not_paused]
    pub fn draw_loan(
        e: &Env,
        to: Address,
        metadata_uri: String,
        economics: ImmutableLoanData,
        initial_ccr: u32,
        initial_location: LocationUpdate,
    ) -> u32 {
        extend_instance(e);
        if u128::from(initial_ccr) < ONE {
            panic_with_error!(e, LoanRegistryError::LowCcr);
        }
        if economics.original_senior_tranche + economics.original_equity_tranche
            != economics.original_facility_size
        {
            panic_with_error!(e, LoanRegistryError::InvalidTranches);
        }
        if economics.original_maturity_date <= economics.origination_date {
            panic_with_error!(e, LoanRegistryError::InvalidMaturityDate);
        }
        if economics.origination_date > e.ledger().timestamp() {
            panic_with_error!(e, LoanRegistryError::InvalidOriginationDate);
        }
        if economics.original_offtaker_price < economics.original_facility_size {
            panic_with_error!(e, LoanRegistryError::InvalidOfftakerPrice);
        }

        let loan_id = store::next_loan_id(e);

        store::set_immutable(e, loan_id, &economics);
        store::set_mutable(
            e,
            loan_id,
            &MutableLoanData {
                next_economics_epochs_id: 1,
                next_repayment_id: 0,
                status: LoanStatus::Performing,
                ccr: initial_ccr,
                last_reported_ccr_timestamp: e.ledger().timestamp(),
                current_maturity_timestamp: economics.original_maturity_date,
                closure_reason: ClosureReason::None,
                current_location: initial_location,
                metadata_uri: metadata_uri.clone(),
            },
        );
        store::set_epoch(
            e,
            loan_id,
            0,
            &EconomicsEpoch {
                accrued_interest: 0,
                effective_from: economics.origination_date,
                maturity_date: economics.original_maturity_date,
                senior_interest_rate: economics.senior_interest_rate,
            },
        );

        Base::mint(e, &to, loan_id);
        store::set_next_loan_id(e, loan_id + 1);

        event::LoanDrawn {
            loan_id,
            holder: to,
            metadata_uri,
        }
        .publish(e);
        loan_id
    }

    /// Updates the mutable, off-chain-reported fields of an active loan
    /// (metadata, status, CCR, location). `status` must be below `Default`.
    #[only_owner]
    #[when_not_paused]
    pub fn update_mutable(
        e: &Env,
        loan_id: u32,
        metadata_uri: String,
        status: LoanStatus,
        new_ccr: u32,
        new_location: LocationUpdate,
    ) {
        extend_instance(e);
        if status.rank() >= LoanStatus::Default.rank() {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status == LoanStatus::Closed {
            panic_with_error!(e, LoanRegistryError::AlreadyClosed);
        }

        mutable.metadata_uri = metadata_uri;
        mutable.status = status.clone();
        mutable.ccr = new_ccr;
        mutable.last_reported_ccr_timestamp = e.ledger().timestamp();
        mutable.current_location = new_location.clone();
        store::set_mutable(e, loan_id, &mutable);

        event::StatusUpdated {
            loan_id,
            new_status: status,
        }
        .publish(e);
        event::CcrUpdated { loan_id, new_ccr }.publish(e);
        event::LocationUpdated {
            loan_id,
            new_location: new_location.location_identifier,
        }
        .publish(e);
    }

    /// Records a repayment against a loan, accumulating it into the cumulative
    /// total and capitalizing interest accrued so far. Returns the repayment ID.
    #[only_owner]
    #[when_not_paused]
    pub fn record_payment(e: &Env, loan_id: u32, repayment: RepaymentData) -> u32 {
        extend_instance(e);
        Self::validate_repayment(e, loan_id, &repayment);

        // Capitalize interest accrued under the current terms before booking the
        // payment; carry the same maturity/rate forward into the new epoch.
        let last_epoch = {
            let mutable = store::get_mutable(e, loan_id);
            store::get_epoch(e, loan_id, mutable.next_economics_epochs_id - 1)
        };
        store::append_economics_epoch(
            e,
            loan_id,
            e.ledger().timestamp(),
            last_epoch.maturity_date,
            last_epoch.senior_interest_rate,
        );

        let mut cumulative = store::get_cumulative_repayment(e, loan_id);
        cumulative.offtaker_received += repayment.offtaker_received;
        cumulative.equity_distributed += repayment.equity_distributed;
        cumulative.senior_principal_repaid += repayment.senior_principal_repaid;
        cumulative.senior_interest += repayment.senior_interest;
        cumulative.mgmt_fee += repayment.mgmt_fee;
        cumulative.perf_fee += repayment.perf_fee;
        cumulative.oet_alloc += repayment.oet_alloc;
        store::set_cumulative_repayment(e, loan_id, &cumulative);

        let mut mutable = store::get_mutable(e, loan_id);
        let repayment_id = mutable.next_repayment_id;
        store::set_repayment(e, loan_id, repayment_id, &repayment);
        mutable.next_repayment_id += 1;
        store::set_mutable(e, loan_id, &mutable);

        event::PaymentRecorded {
            loan_id,
            repayment_id,
            repayment,
        }
        .publish(e);
        repayment_id
    }

    /// Rolls a matured, non-defaulted loan onto new terms, reopening it as
    /// `Performing`.
    #[only_owner]
    #[when_not_paused]
    pub fn rollover(e: &Env, loan_id: u32, new_rate: u32, new_maturity_timestamp: u64) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status.rank() >= LoanStatus::Default.rank() {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }
        if mutable.current_maturity_timestamp > e.ledger().timestamp() {
            panic_with_error!(e, LoanRegistryError::NotMatured);
        }

        // Resume accrual from the prior maturity so the overdue gap
        // [prior_maturity, now] is charged at the new rate — the NotMatured gate
        // above guarantees prior_maturity <= now. Mirrors the off-chain reference.
        let prior_maturity = mutable.current_maturity_timestamp;
        mutable.current_maturity_timestamp = new_maturity_timestamp;
        mutable.status = LoanStatus::Performing;
        store::set_mutable(e, loan_id, &mutable);

        store::append_economics_epoch(e, loan_id, prior_maturity, new_maturity_timestamp, new_rate);

        event::LoanRolledOver {
            loan_id,
            new_rate,
            new_maturity_timestamp,
        }
        .publish(e);
    }

    /// Amends a non-closed loan's rate and maturity, resetting it to
    /// `Performing`.
    #[only_owner]
    #[when_not_paused]
    pub fn amend_economics(e: &Env, loan_id: u32, new_rate: u32, new_maturity_timestamp: u64) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status == LoanStatus::Closed {
            panic_with_error!(e, LoanRegistryError::AlreadyClosed);
        }

        mutable.current_maturity_timestamp = new_maturity_timestamp;
        mutable.status = LoanStatus::Performing;
        store::set_mutable(e, loan_id, &mutable);

        store::append_economics_epoch(
            e,
            loan_id,
            e.ledger().timestamp(),
            new_maturity_timestamp,
            new_rate,
        );

        event::EconomicsAmended {
            loan_id,
            new_rate,
            new_maturity_timestamp,
        }
        .publish(e);
    }

    /// Moves a `Performing`/`WatchList` loan into `Default`.
    #[only_owner]
    #[when_not_paused]
    pub fn set_default(e: &Env, loan_id: u32, ccr: u32) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status.rank() > LoanStatus::WatchList.rank() {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }

        mutable.status = LoanStatus::Default;
        mutable.ccr = ccr;
        store::set_mutable(e, loan_id, &mutable);

        event::LoanDefaulted { loan_id, ccr }.publish(e);
    }

    /// Closes a loan. A defaulted loan may only be closed with
    /// `ClosureReason::Default`.
    #[only_owner]
    #[when_not_paused]
    pub fn close_loan(e: &Env, loan_id: u32, reason: ClosureReason) {
        extend_instance(e);
        store::ensure_loan_exists(e, loan_id);

        let mut mutable = store::get_mutable(e, loan_id);
        if mutable.status == LoanStatus::Closed {
            panic_with_error!(e, LoanRegistryError::AlreadyClosed);
        }
        if mutable.status == LoanStatus::Default && reason != ClosureReason::Default {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }

        mutable.status = LoanStatus::Closed;
        mutable.closure_reason = reason.clone();
        store::set_mutable(e, loan_id, &mutable);

        event::LoanClosed { loan_id, reason }.publish(e);
    }

    /// Sets the address allowed to call [`consume_yield`]. Restricted to the
    /// owner (the access-manager); configured once the yield minter is deployed.
    #[only_owner]
    pub fn set_yield_minter(e: &Env, new_yield_minter: Address) {
        extend_instance(e);
        store::set_yield_minter(e, &new_yield_minter);
        event::YieldMinterSet {
            yield_minter: new_yield_minter,
        }
        .publish(e);
    }

    /// Atomically claims a repayment's yield exactly once: marks it minted and
    /// returns its [`RepaymentData`]. Reverts if the repayment was already
    /// consumed, guarding against double-minting.
    ///
    /// Restricted to the configured yield minter (see [`set_yield_minter`]);
    /// it calls this directly, so no access-manager relay is involved.
    #[when_not_paused]
    pub fn consume_yield(e: &Env, loan_id: u32, repayment_id: u32) -> RepaymentData {
        let yield_minter = store::yield_minter(e)
            .unwrap_or_else(|| panic_with_error!(e, LoanRegistryError::YieldMinterNotConfigured));
        yield_minter.require_auth();
        extend_instance(e);

        store::ensure_loan_exists(e, loan_id);
        if repayment_id >= store::get_mutable(e, loan_id).next_repayment_id {
            panic_with_error!(e, LoanRegistryError::NonExistentRepayment);
        }
        if store::is_minted(e, loan_id, repayment_id) {
            panic_with_error!(e, LoanRegistryError::AlreadyMinted);
        }

        store::set_minted(e, loan_id, repayment_id);
        store::get_repayment(e, loan_id, repayment_id)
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
        store::get_cumulative_repayment(e, loan_id)
    }

    pub fn repayment_data(e: &Env, loan_id: u32, repayment_id: u32) -> RepaymentData {
        store::get_repayment(e, loan_id, repayment_id)
    }

    pub fn economics_epoch(e: &Env, loan_id: u32, epoch_id: u32) -> EconomicsEpoch {
        store::get_epoch(e, loan_id, epoch_id)
    }

    pub fn max_interest(e: &Env, loan_id: u32) -> u128 {
        store::ensure_loan_exists(e, loan_id);
        store::calculate_max_interest(e, loan_id)
    }

    pub fn yield_minter(e: &Env) -> Option<Address> {
        store::yield_minter(e)
    }

    /// Whether the yield for `(loan_id, repayment_id)` exists and has not yet
    /// been consumed — i.e. whether a [`consume_yield`] call would currently
    /// succeed. Read-only convenience for off-chain callers; never panics.
    pub fn can_yield_be_minted(e: &Env, loan_id: u32, repayment_id: u32) -> bool {
        if loan_id >= store::next_loan_id(e) {
            return false;
        }
        if repayment_id >= store::get_mutable(e, loan_id).next_repayment_id {
            return false;
        }
        !store::is_minted(e, loan_id, repayment_id)
    }

    // ################## INTERNAL ##################

    /// Allocations must sum to exactly the off-taker amount,
    /// the loan must be active, senior interest must stay
    /// within the accrued maximum, cumulative principal must stay within the
    /// senior tranche, and cumulative off-taker receipts must stay within the
    /// original off-taker price.
    fn validate_repayment(e: &Env, loan_id: u32, r: &RepaymentData) {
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

        store::ensure_loan_exists(e, loan_id);

        let mutable = store::get_mutable(e, loan_id);
        if mutable.status.rank() >= LoanStatus::Default.rank() {
            panic_with_error!(e, LoanRegistryError::WrongCurrentStatus);
        }

        let max_senior_interest = store::calculate_max_interest(e, loan_id);
        if r.senior_interest > max_senior_interest {
            panic_with_error!(e, LoanRegistryError::InterestExceedsMax);
        }

        let cumulative = store::get_cumulative_repayment(e, loan_id);
        let cumulative_principal = cumulative
            .senior_principal_repaid
            .saturating_add(r.senior_principal_repaid);
        if cumulative_principal > store::get_immutable(e, loan_id).original_senior_tranche {
            panic_with_error!(e, LoanRegistryError::PrincipalExceedsTranche);
        }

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
