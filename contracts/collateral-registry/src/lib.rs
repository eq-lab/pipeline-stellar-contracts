#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, vec, Address, BytesN, Env, IntoVal, String, Symbol,
    Vec,
};
use stellar_access::ownable::{self as ownable, Ownable};
use stellar_contract_utils::pausable::{self as pausable, Pausable};
use stellar_contract_utils::upgradeable::{self as upgradeable, Upgradeable};
use stellar_macros::{only_owner, when_not_paused};
use ttl::extend_instance;

mod error;
mod event;
mod interface;
mod storage;
mod types;

pub use error::CollateralRegistryError;
pub use types::{
    CargoDetails, CargoValuationMode, Control, ControlKind, Doc, DocKind, Location, LocationType,
    Lot, LotKind, LotStage, Mark, PledgeLot, ReceivableDetails, ReceivableForm, ReleaseReason,
    Sale, Unit,
};

use storage as store;

#[cfg(test)]
mod test;

/// `value_per_unit` a USD lot is auto-marked at by `pledge` (par, 7dp scale).
pub const PAR_VALUE: i128 = 10_000_000;
const MAX_DOCS_PER_LOT: u32 = 16;
const BPS_ONE: i128 = 10_000;

/// See [`Lot`] for why `location`/`mark` are 0-or-1-element `Vec`s rather
/// than `Option`.
fn some_location(e: &Env, location: Option<Location>) -> Vec<Location> {
    let mut v = Vec::new(e);
    if let Some(l) = location {
        v.push_back(l);
    }
    v
}

fn first_location(v: &Vec<Location>) -> Option<Location> {
    v.get(0)
}

fn some_mark(e: &Env, mark: Option<Mark>) -> Vec<Mark> {
    let mut v = Vec::new(e);
    if let Some(m) = mark {
        v.push_back(m);
    }
    v
}

fn first_mark(v: &Vec<Mark>) -> Option<Mark> {
    v.get(0)
}

#[contract]
pub struct CollateralRegistry;

#[contractimpl]
impl CollateralRegistry {
    /// * `owner` - Account granted ownership (intended to be the access-manager).
    /// * `loan_registry` - The loan registry this contract reads (never writes to).
    pub fn __constructor(e: &Env, owner: Address, loan_registry: Address) {
        extend_instance(e);
        ownable::set_owner(e, &owner);
        store::set_loan_registry(e, &loan_registry);
    }

    // ################## LOT LIFECYCLE ##################

    /// Pledges a new lot against `loan_id`. Requires the loan to exist and
    /// not be `Closed`. Returns the assigned `lot_id`.
    #[only_owner]
    #[when_not_paused]
    pub fn pledge(e: &Env, loan_id: u32, lot: PledgeLot) -> u32 {
        extend_instance(e);
        if Self::loan_status(e, loan_id) == interface::LoanStatus::Closed {
            panic_with_error!(e, CollateralRegistryError::LoanClosed);
        }

        let PledgeLot {
            kind,
            unit,
            quantity,
            location,
            haircut_bps,
        } = lot;
        let location = first_location(&location);

        if quantity <= 0 {
            panic_with_error!(e, CollateralRegistryError::InvalidQuantity);
        }
        if haircut_bps > 10_000 {
            panic_with_error!(e, CollateralRegistryError::InvalidHaircut);
        }

        let (stage, location) = match &kind {
            LotKind::Cargo(_) => {
                if unit == Unit::Usd {
                    panic_with_error!(e, CollateralRegistryError::InvalidUnit);
                }
                if let Some(existing) = Self::existing_cargo_unit(e, loan_id) {
                    if existing != unit {
                        panic_with_error!(e, CollateralRegistryError::CargoUnitMismatch);
                    }
                }
                (LotStage::Pledged, location)
            }
            LotKind::Receivable(_) => {
                if unit != Unit::Usd {
                    panic_with_error!(e, CollateralRegistryError::InvalidUnit);
                }
                if location.is_some() {
                    panic_with_error!(e, CollateralRegistryError::InvalidLocation);
                }
                (LotStage::Assigned, None)
            }
        };

        let mark = if unit == Unit::Usd {
            Some(Mark {
                value_per_unit: PAR_VALUE,
                at: e.ledger().timestamp(),
                benchmark: Symbol::new(e, "PAR"),
                report_hash: BytesN::from_array(e, &[0u8; 32]),
            })
        } else {
            None
        };

        let lot_id = store::reserve_lot_id(e, loan_id);
        store::set_lot(
            e,
            loan_id,
            lot_id,
            &Lot {
                kind,
                unit,
                quantity,
                stage,
                location: some_location(e, location),
                control: Control {
                    kind: ControlKind::None,
                    reference: String::from_str(e, ""),
                },
                docs: Vec::new(e),
                haircut_bps,
                mark: some_mark(e, mark),
            },
        );

        event::Pledged { loan_id, lot_id }.publish(e);
        Self::maybe_margin_call(e, loan_id);
        lot_id
    }

    /// Sets a lot's forced-sale haircut, in bps (≤ 10,000).
    #[only_owner]
    #[when_not_paused]
    pub fn set_haircut(e: &Env, loan_id: u32, lot_id: u32, bps: u32) {
        extend_instance(e);
        store::ensure_lot_exists(e, loan_id, lot_id);
        if bps > 10_000 {
            panic_with_error!(e, CollateralRegistryError::InvalidHaircut);
        }

        let mut lot = store::get_lot(e, loan_id, lot_id);
        lot.haircut_bps = bps;
        store::set_lot(e, loan_id, lot_id, &lot);

        event::HaircutSet {
            loan_id,
            lot_id,
            bps,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Sets a loan's minimum required coverage, in bps. Reverts for a loan the
    /// registry does not know (the coverage check reads it).
    #[only_owner]
    #[when_not_paused]
    pub fn set_floor(e: &Env, loan_id: u32, bps: u32) {
        extend_instance(e);
        store::set_floor_bps(e, loan_id, bps);

        event::FloorSet { loan_id, bps }.publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Sets a lot's valuation mark at the current ledger time. A zero mark
    /// (worthless collateral) is allowed; a negative one is not.
    #[only_owner]
    #[when_not_paused]
    pub fn revalue(
        e: &Env,
        loan_id: u32,
        lot_id: u32,
        value_per_unit: i128,
        benchmark: Symbol,
        report_hash: BytesN<32>,
    ) {
        extend_instance(e);
        store::ensure_lot_exists(e, loan_id, lot_id);
        if value_per_unit < 0 {
            panic_with_error!(e, CollateralRegistryError::InvalidValue);
        }

        let mut lot = store::get_lot(e, loan_id, lot_id);
        lot.mark = some_mark(
            e,
            Some(Mark {
                value_per_unit,
                at: e.ledger().timestamp(),
                benchmark: benchmark.clone(),
                report_hash: report_hash.clone(),
            }),
        );
        store::set_lot(e, loan_id, lot_id, &lot);

        event::Revalued {
            loan_id,
            lot_id,
            value_per_unit,
            benchmark,
            report_hash,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Moves a lot to a non-terminal stage of its own kind, in any order.
    /// Terminal stages (`Delivered` / `Sold` / `Paid`) are only reachable via
    /// `release` / `liquidate`.
    #[only_owner]
    #[when_not_paused]
    pub fn set_stage(
        e: &Env,
        loan_id: u32,
        lot_id: u32,
        stage: LotStage,
        location: Option<Location>,
    ) {
        extend_instance(e);
        store::ensure_lot_exists(e, loan_id, lot_id);

        let mut lot = store::get_lot(e, loan_id, lot_id);
        if stage.is_terminal() {
            panic_with_error!(e, CollateralRegistryError::InvalidStage);
        }
        let fits_kind = match &lot.kind {
            LotKind::Cargo(_) => {
                matches!(
                    stage,
                    LotStage::Pledged | LotStage::Afloat | LotStage::InStorage
                )
            }
            LotKind::Receivable(_) => matches!(
                stage,
                LotStage::Assigned | LotStage::Acknowledged | LotStage::Presented
            ),
        };
        if !fits_kind {
            panic_with_error!(e, CollateralRegistryError::InvalidStage);
        }
        if matches!(lot.kind, LotKind::Receivable(_)) && location.is_some() {
            panic_with_error!(e, CollateralRegistryError::InvalidLocation);
        }

        lot.stage = stage.clone();
        lot.location = some_location(e, location.clone());
        store::set_lot(e, loan_id, lot_id, &lot);

        event::StageUpdated {
            loan_id,
            lot_id,
            stage,
            location,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Sets a lot's controlling document/possession state. Acknowledging a
    /// receivable also moves it from `Assigned` to `Acknowledged`.
    #[only_owner]
    #[when_not_paused]
    pub fn set_control(e: &Env, loan_id: u32, lot_id: u32, control: Control) {
        extend_instance(e);
        store::ensure_lot_exists(e, loan_id, lot_id);

        let mut lot = store::get_lot(e, loan_id, lot_id);
        let valid = matches!(
            (&lot.kind, &control.kind),
            (_, ControlKind::None)
                | (
                    LotKind::Cargo(_),
                    ControlKind::EblToOrderOfTrust | ControlKind::NegotiableWr | ControlKind::Cma,
                )
                | (LotKind::Receivable(_), ControlKind::Acknowledged)
        );
        if !valid {
            panic_with_error!(e, CollateralRegistryError::InvalidControl);
        }

        lot.control = control.clone();
        if control.kind == ControlKind::Acknowledged && lot.stage == LotStage::Assigned {
            lot.stage = LotStage::Acknowledged;
        }
        store::set_lot(e, loan_id, lot_id, &lot);

        event::ControlUpdated {
            loan_id,
            lot_id,
            control,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Attaches a supporting document reference to a lot (up to 16; no removal).
    #[only_owner]
    #[when_not_paused]
    pub fn add_doc(e: &Env, loan_id: u32, lot_id: u32, kind: DocKind, sha256: BytesN<32>) {
        extend_instance(e);
        store::ensure_lot_exists(e, loan_id, lot_id);

        let mut lot = store::get_lot(e, loan_id, lot_id);
        if lot.docs.len() >= MAX_DOCS_PER_LOT {
            panic_with_error!(e, CollateralRegistryError::TooManyDocs);
        }
        lot.docs.push_back(Doc {
            kind: kind.clone(),
            sha256: sha256.clone(),
        });
        store::set_lot(e, loan_id, lot_id, &lot);

        event::DocAdded {
            loan_id,
            lot_id,
            kind,
            sha256,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Corrects a lot's quantity to `new_qty` (a physical/valuation
    /// correction; use `release` for a normal drawdown).
    #[only_owner]
    #[when_not_paused]
    pub fn adjust_quantity(
        e: &Env,
        loan_id: u32,
        lot_id: u32,
        new_qty: i128,
        reason: String,
        sha256: BytesN<32>,
    ) {
        extend_instance(e);
        store::ensure_lot_exists(e, loan_id, lot_id);
        if new_qty < 0 {
            panic_with_error!(e, CollateralRegistryError::InvalidQuantity);
        }

        let mut lot = store::get_lot(e, loan_id, lot_id);
        let old = lot.quantity;
        lot.quantity = new_qty;
        store::set_lot(e, loan_id, lot_id, &lot);

        event::QuantityAdjusted {
            loan_id,
            lot_id,
            old,
            new: new_qty,
            reason,
            sha256,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Releases `qty` of a lot back (payment, LC acceptance, substitution,
    /// loss, ...). At zero remaining, the lot reaches its terminal stage.
    #[only_owner]
    #[when_not_paused]
    pub fn release(
        e: &Env,
        loan_id: u32,
        lot_id: u32,
        qty: i128,
        reason: ReleaseReason,
        ref_hash: BytesN<32>,
    ) {
        extend_instance(e);
        store::ensure_lot_exists(e, loan_id, lot_id);
        if qty <= 0 {
            panic_with_error!(e, CollateralRegistryError::InvalidQuantity);
        }

        let mut lot = store::get_lot(e, loan_id, lot_id);
        if qty > lot.quantity {
            panic_with_error!(e, CollateralRegistryError::InsufficientQuantity);
        }
        lot.quantity -= qty;
        if lot.quantity == 0 {
            lot.stage = Self::terminal_stage(&lot.kind);
        }
        store::set_lot(e, loan_id, lot_id, &lot);

        event::Released {
            loan_id,
            lot_id,
            qty,
            reason,
            ref_hash,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
    }

    /// Forces a sale of `qty` of a lot on a `Default` loan. At zero
    /// remaining, the lot reaches its terminal stage. The cash is booked
    /// separately, by the minter's `repay(sale_id)` flow. Returns the
    /// assigned `sale_id`.
    #[only_owner]
    #[when_not_paused]
    pub fn liquidate(e: &Env, loan_id: u32, lot_id: u32, qty: i128) -> u32 {
        extend_instance(e);
        if Self::loan_status(e, loan_id) != interface::LoanStatus::Default {
            panic_with_error!(e, CollateralRegistryError::WrongLoanStatus);
        }
        store::ensure_lot_exists(e, loan_id, lot_id);
        if qty <= 0 {
            panic_with_error!(e, CollateralRegistryError::InvalidQuantity);
        }

        let mut lot = store::get_lot(e, loan_id, lot_id);
        if qty > lot.quantity {
            panic_with_error!(e, CollateralRegistryError::InsufficientQuantity);
        }
        lot.quantity -= qty;
        if lot.quantity == 0 {
            // A forced sale reaches `Sold` for cargo, distinct from `release`'s
            // `Delivered` (a normal, voluntary drawdown).
            lot.stage = match &lot.kind {
                LotKind::Cargo(_) => LotStage::Sold,
                LotKind::Receivable(_) => LotStage::Paid,
            };
        }
        store::set_lot(e, loan_id, lot_id, &lot);

        let sale_id = store::reserve_sale_id(e, loan_id);
        store::set_sale(
            e,
            loan_id,
            sale_id,
            &Sale {
                loan_id,
                lot_id,
                qty,
                at: e.ledger().timestamp(),
            },
        );

        event::Liquidated {
            loan_id,
            lot_id,
            sale_id,
            qty,
        }
        .publish(e);
        Self::maybe_margin_call(e, loan_id);
        sale_id
    }

    /// Emits [`event::MarginCall`] if `coverage(loan_id)` is currently below
    /// `floor_bps`. Callable by anyone; every state-mutating method above
    /// runs this same check at its end.
    pub fn check_coverage(e: &Env, loan_id: u32) {
        Self::maybe_margin_call(e, loan_id);
    }

    // ################## ADMIN ##################

    #[only_owner]
    pub fn set_loan_registry(e: &Env, new_loan_registry: Address) {
        extend_instance(e);
        store::set_loan_registry(e, &new_loan_registry);
        event::LoanRegistrySet {
            loan_registry: new_loan_registry,
        }
        .publish(e);
    }

    // ################## VIEWS ##################

    pub fn lots(e: &Env, loan_id: u32) -> Vec<Lot> {
        let count = store::next_lot_id(e, loan_id);
        let mut result = Vec::new(e);
        for lot_id in 0..count {
            result.push_back(store::get_lot(e, loan_id, lot_id));
        }
        result
    }

    pub fn lot(e: &Env, loan_id: u32, lot_id: u32) -> Lot {
        store::ensure_lot_exists(e, loan_id, lot_id);
        store::get_lot(e, loan_id, lot_id)
    }

    /// Sum of `quantity` across the loan's cargo lots (mirrored off-chain by
    /// the CARGO token's supply).
    pub fn cargo_quantity(e: &Env, loan_id: u32) -> i128 {
        let mut total: i128 = 0;
        for lot in Self::lots(e, loan_id).iter() {
            if matches!(lot.kind, LotKind::Cargo(_)) {
                total += lot.quantity;
            }
        }
        total
    }

    /// Sum, over lots with `control != None`, of
    /// `quantity * value_per_unit * (10_000 - haircut_bps)`, divided once at
    /// the end by `10_000 * 1e7`. A qualifying lot with no mark yet
    /// contributes zero.
    pub fn collateral_value(e: &Env, loan_id: u32) -> i128 {
        let mut numerator: i128 = 0;
        for lot in Self::lots(e, loan_id).iter() {
            if lot.control.kind == ControlKind::None {
                continue;
            }
            let Some(mark) = first_mark(&lot.mark) else {
                continue;
            };
            let haircut_factor = BPS_ONE - i128::from(lot.haircut_bps);
            let term = lot
                .quantity
                .checked_mul(mark.value_per_unit)
                .and_then(|v| v.checked_mul(haircut_factor))
                .unwrap_or_else(|| panic_with_error!(e, CollateralRegistryError::Overflow));
            numerator = numerator
                .checked_add(term)
                .unwrap_or_else(|| panic_with_error!(e, CollateralRegistryError::Overflow));
        }
        numerator
            .checked_div(BPS_ONE * 10_000_000)
            .unwrap_or_else(|| panic_with_error!(e, CollateralRegistryError::Overflow))
    }

    /// `collateral_value / (outstanding + accrued_interest)`, in bps.
    /// `u32::MAX` when the denominator is zero or the ratio overflows a `u32`.
    pub fn coverage(e: &Env, loan_id: u32) -> u32 {
        let denominator = Self::loan_debt(e, loan_id);
        if denominator == 0 {
            return u32::MAX;
        }
        let value = Self::collateral_value(e, loan_id);
        let value = if value < 0 { 0 } else { value as u128 };
        match value
            .checked_mul(10_000)
            .and_then(|n| n.checked_div(denominator))
        {
            Some(bps) if bps <= u128::from(u32::MAX) => bps as u32,
            _ => u32::MAX,
        }
    }

    /// Seconds since the oldest mark among the lots that count toward
    /// coverage (`control != None`). `u64::MAX` if one of them has no mark
    /// yet; `0` if none count.
    pub fn mark_age(e: &Env, loan_id: u32) -> u64 {
        let mut oldest: Option<u64> = None;
        let mut missing_mark = false;
        for lot in Self::lots(e, loan_id).iter() {
            if lot.control.kind == ControlKind::None {
                continue;
            }
            match first_mark(&lot.mark) {
                None => missing_mark = true,
                Some(mark) => {
                    oldest = Some(match oldest {
                        Some(o) if o <= mark.at => o,
                        _ => mark.at,
                    });
                }
            }
        }
        if missing_mark {
            return u64::MAX;
        }
        match oldest {
            None => 0,
            Some(at) => e.ledger().timestamp() - at,
        }
    }

    pub fn floor_bps(e: &Env, loan_id: u32) -> u32 {
        store::floor_bps(e, loan_id)
    }

    pub fn loan_registry(e: &Env) -> Address {
        store::loan_registry(e)
    }

    // ################## INTERNAL ##################

    fn terminal_stage(kind: &LotKind) -> LotStage {
        match kind {
            LotKind::Cargo(_) => LotStage::Delivered,
            LotKind::Receivable(_) => LotStage::Paid,
        }
    }

    fn existing_cargo_unit(e: &Env, loan_id: u32) -> Option<Unit> {
        let count = store::next_lot_id(e, loan_id);
        for lot_id in 0..count {
            let lot = store::get_lot(e, loan_id, lot_id);
            if matches!(lot.kind, LotKind::Cargo(_)) {
                return Some(lot.unit);
            }
        }
        None
    }

    fn maybe_margin_call(e: &Env, loan_id: u32) {
        let coverage_bps = Self::coverage(e, loan_id);
        let floor_bps = store::floor_bps(e, loan_id);
        if coverage_bps < floor_bps {
            event::MarginCall {
                loan_id,
                coverage_bps,
                floor_bps,
            }
            .publish(e);
        }
    }

    fn loan_status(e: &Env, loan_id: u32) -> interface::LoanStatus {
        let loan_registry = store::loan_registry(e);
        e.invoke_contract(
            &loan_registry,
            &Symbol::new(e, "status"),
            vec![e, loan_id.into_val(e)],
        )
    }

    fn loan_debt(e: &Env, loan_id: u32) -> u128 {
        let loan_registry = store::loan_registry(e);
        let outstanding: u128 = e.invoke_contract(
            &loan_registry,
            &Symbol::new(e, "outstanding"),
            vec![e, loan_id.into_val(e)],
        );
        let accrued: u128 = e.invoke_contract(
            &loan_registry,
            &Symbol::new(e, "accrued_interest"),
            vec![e, loan_id.into_val(e)],
        );
        outstanding + accrued
    }
}

// ################## ADMIN TRAITS ##################

#[contractimpl(contracttrait)]
impl Ownable for CollateralRegistry {}

#[contractimpl(contracttrait)]
impl Pausable for CollateralRegistry {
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
impl Upgradeable for CollateralRegistry {
    #[only_owner]
    fn upgrade(e: &Env, new_wasm_hash: BytesN<32>, _operator: Address) {
        extend_instance(e);
        upgradeable::upgrade(e, &new_wasm_hash);
    }
}
