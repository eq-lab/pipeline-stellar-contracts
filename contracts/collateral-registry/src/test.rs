#![cfg(test)]
use access_manager::{AccessManager, AccessManagerClient};
use loan_registry::{ImmutableLoanData, LoanRegistry, LoanRegistryClient};
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, Ledger as _},
    vec, Address, BytesN, Env, IntoVal, String, Symbol, TryFromVal, Val, Vec,
};

use super::*;

const NAME: &str = "Pipeline Loan Registry";
const SYMBOL: &str = "PLLR";
const TRUSTEE_ROLE: Symbol = symbol_short!("trustee");
const VALUER_ROLE: Symbol = symbol_short!("valuer");

const YEAR: u64 = 31_557_600;
const DEFAULT_SENIOR_TRANCHE: u128 = 1_000_000_000_000;

/// Stands in for sPLUSD's `carve_out`, which the loan registry calls on
/// `set_default`: moves everything asked.
#[contract]
struct MockStakedPlusd;

#[contractimpl]
impl MockStakedPlusd {
    pub fn carve_out(_e: &Env, _caller: Address, _loan_id: u32, amount: i128) -> i128 {
        amount
    }
}

struct Setup<'a> {
    env: Env,
    admin: Address,
    trustee: Address,
    valuer: Address,
    access_manager: AccessManagerClient<'a>,
    loan_registry: LoanRegistryClient<'a>,
    registry: CollateralRegistryClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let trustee = Address::generate(&env);
    let valuer = Address::generate(&env);
    let minter = Address::generate(&env);
    let capital_wallet = Address::generate(&env);

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);

    let loan_registry_addr = env.register(
        LoanRegistry,
        (
            access_manager_addr.clone(),
            String::from_str(&env, NAME),
            String::from_str(&env, SYMBOL),
        ),
    );
    let loan_registry = LoanRegistryClient::new(&env, &loan_registry_addr);

    let registry_addr = env.register(
        CollateralRegistry,
        (access_manager_addr.clone(), loan_registry_addr.clone()),
    );
    let registry = CollateralRegistryClient::new(&env, &registry_addr);

    let e = &env;
    access_manager.execute(
        &loan_registry_addr,
        &Symbol::new(e, "set_minter"),
        &vec![e, minter.clone().into_val(e)],
        &admin,
    );
    access_manager.execute(
        &loan_registry_addr,
        &Symbol::new(e, "set_capital_wallet"),
        &vec![e, capital_wallet.into_val(e)],
        &admin,
    );
    let staked_plusd = env.register(MockStakedPlusd, ());
    access_manager.execute(
        &loan_registry_addr,
        &Symbol::new(e, "set_staked_plusd"),
        &vec![e, staked_plusd.into_val(e)],
        &admin,
    );

    access_manager.set_target_function_role(
        &registry_addr,
        &vec![
            e,
            Symbol::new(e, "pledge"),
            Symbol::new(e, "set_haircut"),
            Symbol::new(e, "set_floor"),
            Symbol::new(e, "set_stage"),
            Symbol::new(e, "set_control"),
            Symbol::new(e, "add_doc"),
            Symbol::new(e, "adjust_quantity"),
            Symbol::new(e, "release"),
            Symbol::new(e, "liquidate"),
            Symbol::new(e, "pause"),
            Symbol::new(e, "unpause"),
        ],
        &TRUSTEE_ROLE,
        &admin,
    );
    access_manager.grant_role(&TRUSTEE_ROLE, &trustee, &0, &admin);

    access_manager.set_target_function_role(
        &registry_addr,
        &vec![e, Symbol::new(e, "revalue")],
        &VALUER_ROLE,
        &admin,
    );
    access_manager.grant_role(&VALUER_ROLE, &valuer, &0, &admin);

    Setup {
        env,
        admin,
        trustee,
        valuer,
        access_manager,
        loan_registry,
        registry,
    }
}

fn exec(s: &Setup, target: &Address, caller: &Address, func: &str, args: Vec<Val>) -> Val {
    s.access_manager
        .execute(target, &Symbol::new(&s.env, func), &args, caller)
}

fn exec_registry(s: &Setup, caller: &Address, func: &str, args: Vec<Val>) -> Val {
    exec(s, &s.registry.address, caller, func, args)
}

fn default_loan_economics(e: &Env) -> ImmutableLoanData {
    ImmutableLoanData {
        borrower_ref: BytesN::from_array(e, &[1u8; 32]),
        original_facility_size: DEFAULT_SENIOR_TRANCHE + 200_000_000_000,
        original_senior_tranche: DEFAULT_SENIOR_TRANCHE,
        original_equity_tranche: 200_000_000_000,
        original_offtaker_price: DEFAULT_SENIOR_TRANCHE + 200_000_000_000,
        senior_interest_rate: 100_000,
        origination_date: 0,
        original_maturity_date: YEAR,
    }
}

/// Draws a loan (via the ADMIN default role) and, if `disburse_amount > 0`,
/// draws it down through the minter.
fn draw_loan(s: &Setup, disburse_amount: u128) -> u32 {
    let e = &s.env;
    let ret = exec(
        s,
        &s.loan_registry.address,
        &s.admin,
        "draw_loan",
        vec![
            e,
            String::from_str(e, "uri").into_val(e),
            default_loan_economics(e).into_val(e),
        ],
    );
    let loan_id = u32::try_from_val(e, &ret).unwrap();
    if disburse_amount > 0 {
        s.loan_registry.disburse(&loan_id, &disburse_amount);
    }
    loan_id
}

fn default_cargo_lot(e: &Env, unit: Unit, quantity: i128, haircut_bps: u32) -> PledgeLot {
    PledgeLot {
        kind: LotKind::Cargo(CargoDetails {
            commodity: String::from_str(e, "copper concentrate"),
            valuation_mode: CargoValuationMode::MetalConcentrate,
        }),
        unit,
        quantity,
        location: Vec::new(e),
        haircut_bps,
    }
}

fn default_receivable_lot(e: &Env, quantity: i128) -> PledgeLot {
    PledgeLot {
        kind: LotKind::Receivable(ReceivableDetails {
            obligor_ref: BytesN::from_array(e, &[9u8; 32]),
            due_date: YEAR,
            form: ReceivableForm::OpenAccount,
        }),
        unit: Unit::Usd,
        quantity,
        location: Vec::new(e),
        haircut_bps: 0,
    }
}

fn pledge(s: &Setup, loan_id: u32, lot: PledgeLot) -> u32 {
    let e = &s.env;
    let ret = exec_registry(
        s,
        &s.trustee,
        "pledge",
        vec![e, loan_id.into_val(e), lot.into_val(e)],
    );
    u32::try_from_val(e, &ret).unwrap()
}

fn acknowledged_control(e: &Env) -> Control {
    Control {
        kind: ControlKind::Acknowledged,
        reference: String::from_str(e, "ack"),
    }
}

fn ebl_control(e: &Env) -> Control {
    Control {
        kind: ControlKind::EblToOrderOfTrust,
        reference: String::from_str(e, "ebl-1"),
    }
}

// ################## CONSTRUCTOR / ADMIN ##################

#[test]
fn constructor_sets_owner_and_loan_registry() {
    let s = setup();
    assert_eq!(
        s.registry.get_owner(),
        Some(s.access_manager.address.clone())
    );
    assert_eq!(s.registry.loan_registry(), s.loan_registry.address);
}

#[test]
fn set_loan_registry_updates_config() {
    let s = setup();
    let other = Address::generate(&s.env);
    exec_registry(
        &s,
        &s.admin,
        "set_loan_registry",
        vec![&s.env, other.clone().into_val(&s.env)],
    );
    assert_eq!(s.registry.loan_registry(), other);
}

// ################## PLEDGE ##################

#[test]
fn pledge_cargo_sets_initial_state() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 1_000, 1_000));

    assert_eq!(lot_id, 0);
    let lot = s.registry.lot(&loan_id, &lot_id);
    assert_eq!(lot.stage, LotStage::Pledged);
    assert_eq!(lot.control.kind, ControlKind::None);
    assert_eq!(lot.docs.len(), 0);
    assert!(lot.mark.is_empty());
    assert_eq!(lot.quantity, 1_000);
}

#[test]
fn pledge_receivable_sets_par_mark_and_assigned_stage() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    s.env.ledger().set_timestamp(42);
    let lot_id = pledge(&s, loan_id, default_receivable_lot(e, 5_000));

    let lot = s.registry.lot(&loan_id, &lot_id);
    assert_eq!(lot.stage, LotStage::Assigned);
    let mark = first_mark(&lot.mark).expect("USD lot is marked at pledge");
    assert_eq!(mark.value_per_unit, PAR_VALUE);
    assert_eq!(mark.at, 42);
}

#[test]
fn pledge_rejects_on_closed_loan() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    exec(
        &s,
        &s.loan_registry.address,
        &s.admin,
        "close_loan",
        vec![
            e,
            loan_id.into_val(e),
            loan_registry::ClosureReason::Cancelled.into_val(e),
        ],
    );
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "pledge"),
        &vec![
            e,
            loan_id.into_val(e),
            default_cargo_lot(e, Unit::Dmt, 100, 0).into_val(e),
        ],
        &s.trustee,
    );
    assert!(result.is_err());
}

#[test]
fn pledge_rejects_non_positive_quantity() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    assert_eq!(
        s.registry
            .try_pledge(&loan_id, &default_cargo_lot(e, Unit::Dmt, 0, 0)),
        Err(Ok(CollateralRegistryError::InvalidQuantity.into()))
    );
}

#[test]
fn pledge_rejects_haircut_over_cap() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    assert_eq!(
        s.registry
            .try_pledge(&loan_id, &default_cargo_lot(e, Unit::Dmt, 100, 10_001)),
        Err(Ok(CollateralRegistryError::InvalidHaircut.into()))
    );
}

#[test]
fn pledge_rejects_wrong_unit_for_kind() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    assert_eq!(
        s.registry
            .try_pledge(&loan_id, &default_cargo_lot(e, Unit::Usd, 100, 0)),
        Err(Ok(CollateralRegistryError::InvalidUnit.into()))
    );

    let mut bad_receivable = default_receivable_lot(e, 100);
    bad_receivable.unit = Unit::Mt;
    assert_eq!(
        s.registry.try_pledge(&loan_id, &bad_receivable),
        Err(Ok(CollateralRegistryError::InvalidUnit.into()))
    );
}

#[test]
fn pledge_rejects_cargo_unit_mismatch() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    assert_eq!(
        s.registry
            .try_pledge(&loan_id, &default_cargo_lot(e, Unit::Mt, 50, 0)),
        Err(Ok(CollateralRegistryError::CargoUnitMismatch.into()))
    );
    // A matching unit is fine.
    pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 50, 0));
}

#[test]
fn pledge_rejects_location_on_receivable() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let mut bad = default_receivable_lot(e, 100);
    bad.location = vec![
        e,
        Location {
            location_type: LocationType::Warehouse,
            identifier: String::from_str(e, "wh-1"),
            tracking_url: String::from_str(e, "https://example.com"),
        },
    ];
    assert_eq!(
        s.registry.try_pledge(&loan_id, &bad),
        Err(Ok(CollateralRegistryError::InvalidLocation.into()))
    );
}

#[test]
fn pledge_enforces_lot_cap() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    for _ in 0..32 {
        pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 1, 0));
    }
    assert_eq!(
        s.registry
            .try_pledge(&loan_id, &default_cargo_lot(e, Unit::Dmt, 1, 0)),
        Err(Ok(CollateralRegistryError::TooManyLots.into()))
    );
}

// ################## set_haircut / set_floor ##################

#[test]
fn set_haircut_updates_value() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 500));
    exec_registry(
        &s,
        &s.trustee,
        "set_haircut",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            2_000u32.into_val(e),
        ],
    );
    assert_eq!(s.registry.lot(&loan_id, &lot_id).haircut_bps, 2_000);
}

#[test]
fn set_haircut_rejects_over_cap() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    assert_eq!(
        s.registry.try_set_haircut(&loan_id, &lot_id, &10_001),
        Err(Ok(CollateralRegistryError::InvalidHaircut.into()))
    );
}

#[test]
fn set_floor_updates_value_and_can_exceed_10000() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    exec_registry(
        &s,
        &s.trustee,
        "set_floor",
        vec![e, loan_id.into_val(e), 12_000u32.into_val(e)],
    );
    assert_eq!(s.registry.floor_bps(&loan_id), 12_000);
}

#[test]
fn set_floor_rejects_unknown_loans() {
    let s = setup();
    assert_eq!(
        s.registry.try_set_floor(&77, &12_000).err(),
        Some(Ok(
            loan_registry::LoanRegistryError::NonExistentLoanId.into()
        ))
    );
}

// ################## revalue ##################

#[test]
fn revalue_rejects_negative_marks_but_allows_zero() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    let report = BytesN::<32>::from_array(e, &[2u8; 32]);
    let lme = Symbol::new(e, "LME");

    assert_eq!(
        s.registry
            .try_revalue(&loan_id, &lot_id, &-1, &lme, &report)
            .err(),
        Some(Ok(CollateralRegistryError::InvalidValue.into()))
    );
    s.registry.revalue(&loan_id, &lot_id, &0, &lme, &report);
    let mark = first_mark(&s.registry.lot(&loan_id, &lot_id).mark).unwrap();
    assert_eq!(mark.value_per_unit, 0);
}

#[test]
fn revalue_sets_mark() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));

    s.env.ledger().set_timestamp(777);
    exec_registry(
        &s,
        &s.valuer,
        "revalue",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            500_000_000i128.into_val(e),
            Symbol::new(e, "LME").into_val(e),
            BytesN::<32>::from_array(e, &[2u8; 32]).into_val(e),
        ],
    );
    let mark = first_mark(&s.registry.lot(&loan_id, &lot_id).mark).unwrap();
    assert_eq!(mark.value_per_unit, 500_000_000);
    assert_eq!(mark.at, 777);
    assert_eq!(mark.benchmark, Symbol::new(e, "LME"));
}

#[test]
fn revalue_rejects_non_valuer() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "revalue"),
        &vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            1i128.into_val(e),
            Symbol::new(e, "LME").into_val(e),
            BytesN::<32>::from_array(e, &[0u8; 32]).into_val(e),
        ],
        &s.trustee,
    );
    assert!(result.is_err());
}

// ################## set_stage ##################

#[test]
fn set_stage_moves_cargo_freely_between_non_terminal_stages() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));

    let location = Location {
        location_type: LocationType::Vessel,
        identifier: String::from_str(e, "MV Example"),
        tracking_url: String::from_str(e, "https://example.com"),
    };
    exec_registry(
        &s,
        &s.trustee,
        "set_stage",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            LotStage::Afloat.into_val(e),
            Some(location.clone()).into_val(e),
        ],
    );
    let lot = s.registry.lot(&loan_id, &lot_id);
    assert_eq!(lot.stage, LotStage::Afloat);
    assert_eq!(first_location(&lot.location), Some(location));

    // "any order": back to Pledged is fine.
    exec_registry(
        &s,
        &s.trustee,
        "set_stage",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            LotStage::Pledged.into_val(e),
            None::<Location>.into_val(e),
        ],
    );
    assert_eq!(s.registry.lot(&loan_id, &lot_id).stage, LotStage::Pledged);
}

#[test]
fn set_stage_rejects_terminal_and_wrong_kind_stage() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));

    assert_eq!(
        s.registry
            .try_set_stage(&loan_id, &lot_id, &LotStage::Delivered, &None),
        Err(Ok(CollateralRegistryError::InvalidStage.into()))
    );
    assert_eq!(
        s.registry
            .try_set_stage(&loan_id, &lot_id, &LotStage::Assigned, &None),
        Err(Ok(CollateralRegistryError::InvalidStage.into()))
    );
}

#[test]
fn set_stage_rejects_location_on_receivable() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_receivable_lot(e, 100));
    let location = Location {
        location_type: LocationType::Other,
        identifier: String::from_str(e, "x"),
        tracking_url: String::from_str(e, "x"),
    };
    assert_eq!(
        s.registry
            .try_set_stage(&loan_id, &lot_id, &LotStage::Presented, &Some(location),),
        Err(Ok(CollateralRegistryError::InvalidLocation.into()))
    );
}

// ################## set_control ##################

#[test]
fn set_control_acknowledges_receivable_and_bumps_stage() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_receivable_lot(e, 100));
    assert_eq!(s.registry.lot(&loan_id, &lot_id).stage, LotStage::Assigned);

    exec_registry(
        &s,
        &s.trustee,
        "set_control",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            acknowledged_control(e).into_val(e),
        ],
    );
    let lot = s.registry.lot(&loan_id, &lot_id);
    assert_eq!(lot.control.kind, ControlKind::Acknowledged);
    assert_eq!(lot.stage, LotStage::Acknowledged);
}

#[test]
fn set_control_rejects_mismatched_kind() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let cargo_lot = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    let receivable_lot = pledge(&s, loan_id, default_receivable_lot(e, 100));

    assert_eq!(
        s.registry
            .try_set_control(&loan_id, &cargo_lot, &acknowledged_control(e)),
        Err(Ok(CollateralRegistryError::InvalidControl.into()))
    );
    assert_eq!(
        s.registry
            .try_set_control(&loan_id, &receivable_lot, &ebl_control(e)),
        Err(Ok(CollateralRegistryError::InvalidControl.into()))
    );
}

// ################## add_doc ##################

#[test]
fn add_doc_caps_at_sixteen() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));

    for i in 0..16u8 {
        exec_registry(
            &s,
            &s.trustee,
            "add_doc",
            vec![
                e,
                loan_id.into_val(e),
                lot_id.into_val(e),
                DocKind::Assay.into_val(e),
                BytesN::<32>::from_array(e, &[i; 32]).into_val(e),
            ],
        );
    }
    assert_eq!(s.registry.lot(&loan_id, &lot_id).docs.len(), 16);
    assert_eq!(
        s.registry.try_add_doc(
            &loan_id,
            &lot_id,
            &DocKind::Assay,
            &BytesN::<32>::from_array(e, &[99u8; 32]),
        ),
        Err(Ok(CollateralRegistryError::TooManyDocs.into()))
    );
}

// ################## adjust_quantity / release ##################

#[test]
fn adjust_quantity_updates_value() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));

    exec_registry(
        &s,
        &s.trustee,
        "adjust_quantity",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            80i128.into_val(e),
            String::from_str(e, "shrinkage").into_val(e),
            BytesN::<32>::from_array(e, &[3u8; 32]).into_val(e),
        ],
    );
    assert_eq!(s.registry.lot(&loan_id, &lot_id).quantity, 80);
}

#[test]
fn release_reduces_quantity_and_reaches_terminal_stage() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let cargo_lot = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    let receivable_lot = pledge(&s, loan_id, default_receivable_lot(e, 50));

    exec_registry(
        &s,
        &s.trustee,
        "release",
        vec![
            e,
            loan_id.into_val(e),
            cargo_lot.into_val(e),
            40i128.into_val(e),
            ReleaseReason::Substitution.into_val(e),
            BytesN::<32>::from_array(e, &[4u8; 32]).into_val(e),
        ],
    );
    let lot = s.registry.lot(&loan_id, &cargo_lot);
    assert_eq!(lot.quantity, 60);
    assert_eq!(lot.stage, LotStage::Pledged);

    exec_registry(
        &s,
        &s.trustee,
        "release",
        vec![
            e,
            loan_id.into_val(e),
            cargo_lot.into_val(e),
            60i128.into_val(e),
            ReleaseReason::Payment.into_val(e),
            BytesN::<32>::from_array(e, &[4u8; 32]).into_val(e),
        ],
    );
    assert_eq!(
        s.registry.lot(&loan_id, &cargo_lot).stage,
        LotStage::Delivered
    );

    exec_registry(
        &s,
        &s.trustee,
        "release",
        vec![
            e,
            loan_id.into_val(e),
            receivable_lot.into_val(e),
            50i128.into_val(e),
            ReleaseReason::Payment.into_val(e),
            BytesN::<32>::from_array(e, &[4u8; 32]).into_val(e),
        ],
    );
    assert_eq!(
        s.registry.lot(&loan_id, &receivable_lot).stage,
        LotStage::Paid
    );
}

#[test]
fn release_rejects_exceeding_quantity() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    assert_eq!(
        s.registry.try_release(
            &loan_id,
            &lot_id,
            &101,
            &ReleaseReason::Loss,
            &BytesN::<32>::from_array(e, &[0u8; 32]),
        ),
        Err(Ok(CollateralRegistryError::InsufficientQuantity.into()))
    );
}

// ################## liquidate ##################

#[test]
fn liquidate_requires_default_status() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, DEFAULT_SENIOR_TRANCHE);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "liquidate"),
        &vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            10i128.into_val(e),
        ],
        &s.trustee,
    );
    assert!(result.is_err());
}

#[test]
fn liquidate_reduces_quantity_and_records_sale() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, DEFAULT_SENIOR_TRANCHE);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    exec(
        &s,
        &s.loan_registry.address,
        &s.admin,
        "set_default",
        vec![e, loan_id.into_val(e)],
    );

    s.env.ledger().set_timestamp(555);
    let ret = exec_registry(
        &s,
        &s.trustee,
        "liquidate",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            100i128.into_val(e),
        ],
    );
    let sale_id = u32::try_from_val(e, &ret).unwrap();
    assert_eq!(sale_id, 1);

    let lot = s.registry.lot(&loan_id, &lot_id);
    assert_eq!(lot.quantity, 0);
    assert_eq!(lot.stage, LotStage::Sold);
}

#[test]
fn per_loan_counters_and_floors_stay_out_of_instance_storage() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, DEFAULT_SENIOR_TRANCHE);
    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    exec_registry(
        &s,
        &s.trustee,
        "set_floor",
        vec![e, loan_id.into_val(e), 12_000u32.into_val(e)],
    );
    exec(
        &s,
        &s.loan_registry.address,
        &s.admin,
        "set_default",
        vec![e, loan_id.into_val(e)],
    );
    exec_registry(
        &s,
        &s.trustee,
        "liquidate",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            100i128.into_val(e),
        ],
    );

    // The instance is loaded on every call: per-loan keys would grow it
    // without bound.
    e.as_contract(&s.registry.address, || {
        for key in [
            storage::DataKey::NextLotId(loan_id),
            storage::DataKey::NextSaleId(loan_id),
            storage::DataKey::FloorBps(loan_id),
        ] {
            assert!(!e.storage().instance().has(&key));
            assert!(e.storage().persistent().has(&key));
        }
    });
    assert_eq!(s.registry.floor_bps(&loan_id), 12_000);
}

// ################## views ##################

#[test]
fn lots_and_cargo_quantity_views() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 250, 0));
    pledge(&s, loan_id, default_receivable_lot(e, 999));

    assert_eq!(s.registry.lots(&loan_id).len(), 3);
    assert_eq!(s.registry.cargo_quantity(&loan_id), 350);
}

#[test]
fn collateral_value_only_counts_controlled_and_marked_lots() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);

    // 1000 units at $50/unit (7dp), 10% haircut, but not yet controlled: 0.
    let lot_id = pledge(
        &s,
        loan_id,
        default_cargo_lot(e, Unit::Dmt, 10_000_000_000, 1_000),
    );
    assert_eq!(s.registry.collateral_value(&loan_id), 0);

    exec_registry(
        &s,
        &s.valuer,
        "revalue",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            500_000_000i128.into_val(e),
            Symbol::new(e, "LME").into_val(e),
            BytesN::<32>::from_array(e, &[0u8; 32]).into_val(e),
        ],
    );
    // Marked but still uncontrolled: still 0.
    assert_eq!(s.registry.collateral_value(&loan_id), 0);

    exec_registry(
        &s,
        &s.trustee,
        "set_control",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            ebl_control(e).into_val(e),
        ],
    );
    // 10_000_000_000 * 500_000_000 * 9000 / (10000 * 10_000_000) = 450_000_000_000
    assert_eq!(s.registry.collateral_value(&loan_id), 450_000_000_000);
}

#[test]
fn coverage_is_max_with_no_debt_and_computed_otherwise() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);
    let lot_id = pledge(
        &s,
        loan_id,
        default_cargo_lot(e, Unit::Dmt, 10_000_000_000, 1_000),
    );
    exec_registry(
        &s,
        &s.valuer,
        "revalue",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            500_000_000i128.into_val(e),
            Symbol::new(e, "LME").into_val(e),
            BytesN::<32>::from_array(e, &[0u8; 32]).into_val(e),
        ],
    );
    exec_registry(
        &s,
        &s.trustee,
        "set_control",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            ebl_control(e).into_val(e),
        ],
    );
    // No debt yet (loan Approved, never disbursed): MAX.
    assert_eq!(s.registry.coverage(&loan_id), u32::MAX);

    s.loan_registry.disburse(&loan_id, &225_000_000_000);
    // collateral_value 450_000_000_000 / outstanding 225_000_000_000 = 200% = 20000bps.
    assert_eq!(s.registry.coverage(&loan_id), 20_000);
}

#[test]
fn mark_age_reflects_oldest_qualifying_mark() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, 0);

    // No qualifying lots at all: 0.
    assert_eq!(s.registry.mark_age(&loan_id), 0);

    let lot_id = pledge(&s, loan_id, default_cargo_lot(e, Unit::Dmt, 100, 0));
    exec_registry(
        &s,
        &s.trustee,
        "set_control",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            ebl_control(e).into_val(e),
        ],
    );
    // Controlled but never marked: MAX.
    assert_eq!(s.registry.mark_age(&loan_id), u64::MAX);

    s.env.ledger().set_timestamp(100);
    exec_registry(
        &s,
        &s.valuer,
        "revalue",
        vec![
            e,
            loan_id.into_val(e),
            lot_id.into_val(e),
            1i128.into_val(e),
            Symbol::new(e, "LME").into_val(e),
            BytesN::<32>::from_array(e, &[0u8; 32]).into_val(e),
        ],
    );
    s.env.ledger().set_timestamp(150);
    assert_eq!(s.registry.mark_age(&loan_id), 50);
}

#[test]
fn check_coverage_does_not_panic_and_is_callable_by_anyone() {
    let s = setup();
    let loan_id = draw_loan(&s, 0);
    let stranger = Address::generate(&s.env);
    let _ = stranger;
    s.registry.check_coverage(&loan_id);
}
