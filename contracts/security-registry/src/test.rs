#![cfg(test)]
use access_manager::{AccessManager, AccessManagerClient};
use loan_registry::{ImmutableLoanData, LoanRegistry, LoanRegistryClient, RepaymentData};
use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, Events as _, Ledger as _},
    vec, Address, BytesN, Env, Event, IntoVal, String, Symbol, TryFromVal, Val, Vec,
};
use stellar_contract_utils::pausable::PausableError;
use stellar_tokens::non_fungible::{burnable::Burn, Mint, NonFungibleTokenError};

use super::*;

const LOAN_REGISTRY_NAME: &str = "Pipeline Loan Registry";
const LOAN_REGISTRY_SYMBOL: &str = "PLLR";

const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;
const START: u64 = 1_000 * DAY;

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
    agent: Address,
    operator: Address,
    second_operator: Address,
    inspector: Address,
    access_manager: AccessManagerClient<'a>,
    loan_registry: LoanRegistryClient<'a>,
    registry: SecurityRegistryClient<'a>,
}

const AGENT_FUNCTIONS: [&str; 10] = [
    "register",
    "perfect",
    "handover",
    "attest",
    "add_doc",
    "release",
    "pay_down",
    "report_mandate_breach",
    "start_enforcement",
    "mark_enforced",
];

const OPERATOR_FUNCTIONS: [&str; 2] = ["record_inspection", "approve_inspection"];

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(START);
    let e = &env;

    let admin = Address::generate(e);
    let agent = Address::generate(e);
    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(e, &access_manager_addr);

    let loan_registry_addr = env.register(
        LoanRegistry,
        (
            access_manager_addr.clone(),
            String::from_str(e, LOAN_REGISTRY_NAME),
            String::from_str(e, LOAN_REGISTRY_SYMBOL),
            env.register(MockStakedPlusd, ()),
            Address::generate(e),
        ),
    );
    for (func, arg) in [
        ("set_minter", Address::generate(e)),
        ("set_capital_wallet", Address::generate(e)),
    ] {
        access_manager.execute(
            &loan_registry_addr,
            &Symbol::new(e, func),
            &vec![e, arg.into_val(e)],
            &admin,
        );
    }

    let registry_addr = env.register(
        SecurityRegistry,
        (access_manager_addr.clone(), loan_registry_addr.clone()),
    );
    let security_agent = Symbol::new(e, "SECURITY_AGENT");
    let mut functions = Vec::new(e);
    for f in AGENT_FUNCTIONS {
        functions.push_back(Symbol::new(e, f));
    }
    access_manager.set_target_function_role(&registry_addr, &functions, &security_agent, &admin);
    access_manager.grant_role(&security_agent, &agent, &0, &admin);

    let inspection_operator = Symbol::new(e, "INSPECTION_OPERATOR");
    let mut functions = Vec::new(e);
    for f in OPERATOR_FUNCTIONS {
        functions.push_back(Symbol::new(e, f));
    }
    access_manager.set_target_function_role(
        &registry_addr,
        &functions,
        &inspection_operator,
        &admin,
    );
    let operator = Address::generate(e);
    let second_operator = Address::generate(e);
    access_manager.grant_role(&inspection_operator, &operator, &0, &admin);
    access_manager.grant_role(&inspection_operator, &second_operator, &0, &admin);

    let registry = SecurityRegistryClient::new(e, &registry_addr);
    let inspector = Address::generate(e);
    registry.set_inspectors(&vec![e, inspector.clone()]);

    Setup {
        loan_registry: LoanRegistryClient::new(e, &loan_registry_addr),
        registry,
        env,
        admin,
        agent,
        operator,
        second_operator,
        inspector,
        access_manager,
    }
}

fn h(e: &Env, n: u8) -> BytesN<32> {
    BytesN::from_array(e, &[n; 32])
}

fn loan_call(s: &Setup, func: &str, args: Vec<Val>) -> Val {
    s.access_manager.execute(
        &s.loan_registry.address,
        &Symbol::new(&s.env, func),
        &args,
        &s.admin,
    )
}

const SENIOR: u128 = 6_000_000 * UNIT as u128;

/// The doc's loan 42: $6,000,000 senior for 90 days at 12 % a year, with no
/// co-lender, disbursed when `disburse` is true.
fn draw_loan(s: &Setup, disburse: bool) -> u32 {
    let loan_id = draw_facility(s, SENIOR, 0);
    if disburse {
        s.loan_registry.disburse(&loan_id, &SENIOR);
    }
    loan_id
}

/// Loan 42 with `senior` from the pool and `co_lent` beside it, pari passu.
/// Nothing disbursed.
fn draw_facility(s: &Setup, senior: u128, co_lent: u128) -> u32 {
    let e = &s.env;
    let economics = ImmutableLoanData {
        borrower_ref: BytesN::from_array(e, &[1u8; 32]),
        original_facility_size: senior + co_lent,
        original_senior_tranche: senior,
        original_equity_tranche: co_lent,
        original_offtaker_price: 10_500_000 * UNIT as u128,
        senior_interest_rate: 120_000,
        origination_date: START,
        original_maturity_date: START + 90 * DAY,
    };
    let ret = loan_call(
        s,
        "draw_loan",
        vec![
            e,
            String::from_str(e, "uri").into_val(e),
            economics.into_val(e),
        ],
    );
    u32::try_from_val(e, &ret).unwrap()
}

const POOL_SHARE: u128 = 9_000_000 * UNIT as u128;

/// `POOL_SHARE` from the pool and $1,000,000 from a co-lender, with the
/// copper terms. Nothing disbursed.
fn co_lent_loan(s: &Setup) -> u32 {
    let loan_id = draw_facility(s, POOL_SHARE, 1_000_000 * UNIT as u128);
    s.registry.set_terms(&loan_id, &copper_terms());
    loan_id
}

fn copper_terms() -> Terms {
    Terms {
        advance_ratio_bps: 8_000,
        margin_call_ratio_bps: 8_500,
        default_ratio_bps: 9_000,
        cure_period: 7 * DAY,
        price_stale_after: 2 * DAY,
        payment_term: PaymentTerm::OpenAccount,
        grace_period: 10 * DAY,
        default_rate: 180_000,
        originator_fee_rate: 10_000,
        attestation_interval: 7 * DAY,
        inspection_interval: 30 * DAY,
        tolerance_bps: 50,
        grade_tolerance_bps: 100,
        margin_call_at: 0,
        default_breach_at: 0,
    }
}

/// A disbursed loan with the copper terms.
fn loan_with_terms(s: &Setup) -> u32 {
    let loan_id = draw_loan(s, true);
    s.registry.set_terms(&loan_id, &copper_terms());
    loan_id
}

/// `tenths` of a tonne of copper: 10,000 = 1,000 t.
fn goods_record(e: &Env, protection: Protection, tenths: i128) -> NewRecord {
    NewRecord {
        protection,
        commodity: String::from_str(e, "Copper cathodes"),
        unit: Unit::Mt,
        reference_quantity: tenths * UNIT / 10,
        reference_grade: 999_900_000,
        region: String::from_str(e, "Indonesia"),
        site_hash: h(e, 6),
        control: Control {
            kind: ControlKind::Agent,
            reference: String::from_str(e, "3/3 original B/Ls"),
        },
        perfection: Perfection::Endorsement,
        release_condition: h(e, 7),
        docs: vec![
            e,
            Doc {
                kind: DocKind::Ebl,
                sha256: h(e, 8),
            },
        ],
    }
}

fn bl(e: &Env, tenths: i128) -> NewRecord {
    goods_record(e, Protection::EndorsedBl, tenths)
}

fn usd_record(e: &Env, protection: Protection, dollars: i128) -> NewRecord {
    NewRecord {
        protection,
        commodity: String::from_str(e, ""),
        unit: Unit::Usd,
        reference_quantity: dollars * UNIT,
        reference_grade: 0,
        region: String::from_str(e, ""),
        site_hash: h(e, 0),
        control: Control {
            kind: ControlKind::Bank,
            reference: String::from_str(e, "collection account"),
        },
        perfection: Perfection::NoticeAndAcknowledgment,
        release_condition: h(e, 7),
        docs: Vec::new(e),
    }
}

fn register(s: &Setup, loan_id: u32, lot_id: u32, record: &NewRecord) -> u32 {
    s.registry.register(&s.agent, &loan_id, &lot_id, record)
}

fn perfect(s: &Setup, record_id: u32) {
    s.registry.perfect(&s.agent, &record_id, &h(&s.env, 9));
}

fn handover(s: &Setup, from: u32, to: u32) {
    s.registry.handover(&s.agent, &from, &to, &h(&s.env, 12));
}

fn release(s: &Setup, record_id: u32) {
    s.registry.release(&s.agent, &record_id, &h(&s.env, 10));
}

fn mark_enforced(s: &Setup, record_id: u32) {
    s.registry
        .mark_enforced(&s.agent, &record_id, &h(&s.env, 13));
}

/// Registers and perfects a record in a new lot.
fn active(s: &Setup, loan_id: u32, record: &NewRecord) -> u32 {
    let record_id = register(s, loan_id, 0, record);
    perfect(s, record_id);
    record_id
}

/// Marks a record at `dollars` per unit.
fn revalue(s: &Setup, record_id: u32, dollars: i128) {
    let e = &s.env;
    s.registry.revalue(
        &record_id,
        &(dollars * UNIT),
        &Symbol::new(e, "LME"),
        &h(e, 11),
    );
}

fn set_default(s: &Setup, loan_id: u32) {
    loan_call(s, "set_default", vec![&s.env, loan_id.into_val(&s.env)]);
}

/// Repays `dollars` of principal and all the interest accrued.
fn repay_principal(s: &Setup, loan_id: u32, dollars: u128) {
    repay(s, loan_id, dollars * UNIT as u128);
}

/// Repays the loan's principal and interest in full.
fn repay_all(s: &Setup, loan_id: u32) {
    repay(s, loan_id, s.loan_registry.outstanding(&loan_id));
}

/// Repays `principal` (7dp) and all the interest accrued, as the minter
/// would.
fn repay(s: &Setup, loan_id: u32, principal: u128) {
    let interest = s.loan_registry.accrued_interest(&loan_id);
    s.loan_registry.record_payment(
        &loan_id,
        &RepaymentData {
            offtaker_received: principal + interest,
            senior_principal_repaid: principal,
            senior_interest: interest,
            equity_distributed: 0,
            mgmt_fee: 0,
            perf_fee: 0,
            oet_alloc: 0,
        },
    );
}

/// Pays a USD record down to a face of `new_face_dollars`.
fn pay_down(s: &Setup, record_id: u32, new_face_dollars: i128) {
    s.registry.pay_down(
        &s.agent,
        &record_id,
        &(new_face_dollars * UNIT),
        &h(&s.env, 15),
    );
}

/// What the operator types in: `tenths` of a tonne found today, no grade.
fn certificate(s: &Setup, kind: InspectionKind, tenths: i128) -> NewInspection {
    let e = &s.env;
    NewInspection {
        inspector: s.inspector.clone(),
        kind,
        inspected_at: e.ledger().timestamp(),
        region: String::from_str(e, "China"),
        site_hash: h(e, 16),
        quantity: tenths * UNIT / 10,
        grade: 0,
        certificate_hash: h(e, 17),
        certificate_no: String::from_str(e, "QD-2027-0412"),
    }
}

fn enter(s: &Setup, record_id: u32, inspection: &NewInspection) -> u32 {
    s.registry
        .record_inspection(&s.operator, &record_id, inspection)
}

fn approve(s: &Setup, inspection_id: u32) {
    s.registry
        .approve_inspection(&s.second_operator, &inspection_id);
}

/// Enters and approves an inspection.
fn inspect(s: &Setup, record_id: u32, inspection: &NewInspection) -> u32 {
    let inspection_id = enter(s, record_id, inspection);
    approve(s, inspection_id);
    inspection_id
}

/// `debt / value` in bps, rounded up, with the loan registry's debt now.
fn expected_ltv(s: &Setup, loan_id: u32, value: i128) -> u32 {
    let money = s.loan_registry.loan_money(&loan_id);
    ((money.outstanding + money.accrued_interest) * 10_000).div_ceil(value as u128) as u32
}

fn margin_call_at(s: &Setup, loan_id: u32) -> u64 {
    s.registry.terms(&loan_id).margin_call_at
}

fn default_breach_at(s: &Setup, loan_id: u32) -> u64 {
    s.registry.terms(&loan_id).default_breach_at
}

fn err(error: SecurityRegistryError) -> soroban_sdk::Error {
    error.into()
}

/// Whether the registry's last invocation emitted `event`.
fn emitted(s: &Setup, event: impl Event) -> bool {
    let event = event.to_xdr(&s.env, &s.registry.address);
    s.env
        .events()
        .all()
        .filter_by_contract(&s.registry.address)
        .events()
        .contains(&event)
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
    let new_registry = Address::generate(&s.env);
    s.registry.set_loan_registry(&new_registry);
    assert_eq!(s.registry.loan_registry(), new_registry);
}

// ################## register ##################

#[test]
fn register_opens_a_pending_record_in_a_new_lot() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let input = bl(e, 10_000);
    let record_id = register(&s, loan_id, 0, &input);
    assert_eq!(record_id, 1);

    let record = s.registry.record(&record_id);
    assert_eq!(
        record,
        Record {
            record_id: 1,
            loan_id,
            lot_id: 1,
            protection: Protection::EndorsedBl,
            commodity: input.commodity,
            unit: Unit::Mt,
            reference_quantity: 1_000 * UNIT,
            reference_grade: input.reference_grade,
            region: input.region,
            site_hash: input.site_hash,
            control: input.control,
            perfection: Perfection::Endorsement,
            release_condition: input.release_condition,
            docs: input.docs,
            status: RecordStatus::PendingPerfection,
            perfected_at: 0,
            attested_by: None,
            attested_at: 0,
            flagged_by: 0,
            mark: Vec::new(e),
        }
    );
    assert_eq!(s.registry.records(&loan_id), vec![e, record]);
    assert_eq!(s.registry.active_records(&loan_id).len(), 0);

    // Ids are global: the next loan's first record and lot are 2.
    let other_loan = loan_with_terms(&s);
    assert_eq!(register(&s, other_loan, 0, &bl(e, 10)), 2);
    assert_eq!(s.registry.record(&2).lot_id, 2);
}

#[test]
fn register_marks_usd_records_at_par() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(
        &s,
        loan_id,
        0,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );
    let mark = s.registry.record(&record_id).mark.get(0).unwrap();
    assert_eq!(mark.value_per_unit, PAR_VALUE);
    assert_eq!(mark.at, START);
    assert_eq!(mark.benchmark, Symbol::new(e, "PAR"));
}

#[test]
fn register_needs_an_open_loan_with_terms() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, false);
    assert_eq!(
        s.registry.try_register(&s.agent, &loan_id, &0, &bl(e, 10)),
        Err(Ok(err(SecurityRegistryError::NoTerms)))
    );
    assert!(s
        .registry
        .try_register(&s.agent, &99, &0, &bl(e, 10))
        .is_err());

    s.registry.set_terms(&loan_id, &copper_terms());
    loan_call(
        &s,
        "close_loan",
        vec![
            e,
            loan_id.into_val(e),
            loan_registry::ClosureReason::Cancelled.into_val(e),
        ],
    );
    assert_eq!(
        s.registry.try_register(&s.agent, &loan_id, &0, &bl(e, 10)),
        Err(Ok(err(SecurityRegistryError::LoanClosed)))
    );
}

#[test]
fn register_rejects_malformed_records() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let rejects = |record: NewRecord, error: SecurityRegistryError| {
        assert_eq!(
            s.registry.try_register(&s.agent, &loan_id, &0, &record),
            Err(Ok(err(error)))
        );
    };

    rejects(bl(e, 0), SecurityRegistryError::InvalidQuantity);
    rejects(bl(e, -10), SecurityRegistryError::InvalidQuantity);
    rejects(
        NewRecord {
            unit: Unit::Usd,
            ..bl(e, 10)
        },
        SecurityRegistryError::InvalidUnit,
    );
    rejects(
        NewRecord {
            unit: Unit::Mt,
            ..usd_record(e, Protection::AssignedReceivable, 1)
        },
        SecurityRegistryError::InvalidUnit,
    );
    rejects(
        NewRecord {
            region: String::from_str(e, "China"),
            ..usd_record(e, Protection::CashCover, 1)
        },
        SecurityRegistryError::InvalidLocation,
    );
    rejects(
        NewRecord {
            site_hash: h(e, 6),
            ..usd_record(e, Protection::CashCover, 1)
        },
        SecurityRegistryError::InvalidLocation,
    );
    rejects(
        NewRecord {
            commodity: String::from_str(e, "Copper cathodes"),
            ..usd_record(e, Protection::LcProceeds, 1)
        },
        SecurityRegistryError::InvalidCommodity,
    );
    let mut docs = Vec::new(e);
    for n in 0..=MAX_DOCS_PER_RECORD {
        docs.push_back(Doc {
            kind: DocKind::Other,
            sha256: h(e, n as u8),
        });
    }
    rejects(
        NewRecord { docs, ..bl(e, 10) },
        SecurityRegistryError::TooManyDocs,
    );
}

#[test]
fn lots_keep_one_loan_and_one_goods_unit() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = register(&s, loan_id, 0, &bl(e, 10_000));
    let lot_id = s.registry.record(&bl_id).lot_id;

    // Later papers of the same goods, in any unit their kind allows.
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    let receivable = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );
    assert_eq!(s.registry.record(&warehouse).lot_id, lot_id);
    assert_eq!(s.registry.record(&receivable).lot_id, lot_id);

    assert_eq!(
        s.registry.try_register(
            &s.agent,
            &loan_id,
            &lot_id,
            &NewRecord {
                unit: Unit::Dmt,
                ..bl(e, 10)
            }
        ),
        Err(Ok(err(SecurityRegistryError::UnitMismatch)))
    );
    assert_eq!(
        s.registry.try_register(&s.agent, &loan_id, &99, &bl(e, 10)),
        Err(Ok(err(SecurityRegistryError::NonExistentLot)))
    );
    let other_loan = loan_with_terms(&s);
    assert_eq!(
        s.registry
            .try_register(&s.agent, &other_loan, &lot_id, &bl(e, 10)),
        Err(Ok(err(SecurityRegistryError::WrongLot)))
    );

    // A lot opened by a USD record takes its goods unit from the first goods
    // record.
    let prepayment = register(&s, loan_id, 0, &usd_record(e, Protection::Prepayment, 1));
    let prepaid_lot = s.registry.record(&prepayment).lot_id;
    register(
        &s,
        loan_id,
        prepaid_lot,
        &NewRecord {
            unit: Unit::Dmt,
            ..bl(e, 10)
        },
    );
    assert_eq!(
        s.registry
            .try_register(&s.agent, &loan_id, &prepaid_lot, &bl(e, 10)),
        Err(Ok(err(SecurityRegistryError::UnitMismatch)))
    );
}

#[test]
fn open_records_cap_at_32_and_closing_frees_a_slot() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    for _ in 0..32 {
        register(&s, loan_id, 0, &bl(e, 10));
    }
    assert_eq!(
        s.registry.try_register(&s.agent, &loan_id, &0, &bl(e, 10)),
        Err(Ok(err(SecurityRegistryError::TooManyRecords)))
    );
    release(&s, 5);
    let record_id = register(&s, loan_id, 0, &bl(e, 10));
    assert_eq!(record_id, 33);
    let records = s.registry.records(&loan_id);
    assert_eq!(records.len(), 32);
    assert!(records.iter().all(|r| r.record_id != 5));
}

// ################## SECURITY_AGENT calls ##################

#[test]
fn agent_calls_need_the_role_without_delay() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10));

    let stranger = Address::generate(e);
    let delayed = Address::generate(e);
    s.access_manager
        .grant_role(&Symbol::new(e, "SECURITY_AGENT"), &delayed, &DAY, &s.admin);
    let unauthorized = Some(Ok(err(SecurityRegistryError::Unauthorized)));
    for caller in [&stranger, &delayed] {
        let r = &s.registry;
        assert_eq!(
            r.try_register(caller, &loan_id, &0, &bl(e, 10)).err(),
            unauthorized
        );
        assert_eq!(
            r.try_perfect(caller, &record_id, &h(e, 1)).err(),
            unauthorized
        );
        assert_eq!(
            r.try_handover(caller, &record_id, &record_id, &h(e, 1))
                .err(),
            unauthorized
        );
        assert_eq!(r.try_attest(caller, &record_id).err(), unauthorized);
        assert_eq!(
            r.try_add_doc(caller, &record_id, &DocKind::Other, &h(e, 1))
                .err(),
            unauthorized
        );
        assert_eq!(
            r.try_release(caller, &record_id, &h(e, 1)).err(),
            unauthorized
        );
        assert_eq!(
            r.try_pay_down(caller, &record_id, &0, &h(e, 1)).err(),
            unauthorized
        );
        assert_eq!(
            r.try_report_mandate_breach(caller, &loan_id, &h(e, 1))
                .err(),
            unauthorized
        );
        assert_eq!(
            r.try_start_enforcement(caller, &record_id).err(),
            unauthorized
        );
        assert_eq!(
            r.try_mark_enforced(caller, &record_id, &h(e, 1)).err(),
            unauthorized
        );
    }
}

#[test]
fn agent_calls_need_the_callers_auth() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    s.env.mock_auths(&[]);
    assert!(s
        .registry
        .try_register(&s.agent, &loan_id, &0, &bl(e, 10))
        .is_err());
}

#[test]
fn perfect_activates_and_counts_as_the_first_attestation() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10_000));
    e.ledger().set_timestamp(START + DAY);
    perfect(&s, record_id);

    let record = s.registry.record(&record_id);
    assert_eq!(record.status, RecordStatus::Active);
    assert_eq!(record.perfected_at, START + DAY);
    assert_eq!(record.attested_at, START + DAY);
    assert_eq!(record.attested_by, Some(s.agent.clone()));
    assert_eq!(
        record.docs.last().unwrap(),
        Doc {
            kind: DocKind::Perfection,
            sha256: h(e, 9),
        }
    );
    assert_eq!(s.registry.active_records(&loan_id), vec![e, record]);
    assert_eq!(
        s.registry.try_perfect(&s.agent, &record_id, &h(e, 9)),
        Err(Ok(err(SecurityRegistryError::WrongRecordStatus)))
    );
}

#[test]
fn perfect_keeps_one_counting_record_per_lot() {
    let s = setup();
    let e = &s.env;
    // Undisbursed: nothing outstanding, so the agent may release freely.
    let loan_id = draw_loan(&s, false);
    s.registry.set_terms(&loan_id, &copper_terms());
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    let lot_id = s.registry.record(&bl_id).lot_id;

    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    assert_eq!(
        s.registry.try_perfect(&s.agent, &warehouse, &h(e, 9)),
        Err(Ok(err(SecurityRegistryError::LotAlreadyCounted)))
    );
    // Insurance never counts, so it sits beside the B/L.
    let insurance = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    perfect(&s, insurance);

    release(&s, bl_id);
    perfect(&s, warehouse);
    assert_eq!(s.registry.active_records(&loan_id).len(), 2);
}

/// Once the lot's counted paper is under enforcement its goods are being
/// sold: a later paper for them may not count, during the sale or after it,
/// so it cannot cure the margin call or free the cash cover.
#[test]
fn perfect_refuses_a_lot_under_enforcement() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, bl_id, 10_000);
    let lot_id = s.registry.record(&bl_id).lot_id;
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 10_000),
    );
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 3_000_000),
    );
    assert_eq!(s.registry.collateral_value(&loan_id), 13_000_000 * UNIT);

    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &bl_id);
    assert_eq!(s.registry.collateral_value(&loan_id), 3_000_000 * UNIT);
    assert_eq!(margin_call_at(&s, loan_id), START);
    let under_enforcement = Err(Ok(err(SecurityRegistryError::LotEnforcementStarted)));
    assert_eq!(
        s.registry.try_perfect(&s.agent, &warehouse, &h(e, 9)),
        under_enforcement
    );
    // Nor can it take the lot over: the enforced paper is not `Active`.
    assert_eq!(
        s.registry
            .try_handover(&s.agent, &bl_id, &warehouse, &h(e, 12)),
        Err(Ok(err(SecurityRegistryError::WrongRecordStatus)))
    );
    // A paper registered after enforcement started is refused alike.
    let late = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::CollateralManagement, 10_000),
    );
    assert_eq!(
        s.registry.try_perfect(&s.agent, &late, &h(e, 9)),
        under_enforcement
    );
    assert_eq!(
        s.registry.try_release(&s.agent, &cash, &h(e, 10)),
        Err(Ok(err(SecurityRegistryError::LtvTooHigh)))
    );

    // The sale closes the record but not the lot.
    mark_enforced(&s, bl_id);
    assert_eq!(
        s.registry.try_perfect(&s.agent, &warehouse, &h(e, 9)),
        under_enforcement
    );
    // Insurance never counts; the pending papers are released freely.
    let insurance = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    perfect(&s, insurance);
    release(&s, warehouse);
    release(&s, late);
    assert_eq!(s.registry.collateral_value(&loan_id), 3_000_000 * UNIT);
    assert_eq!(margin_call_at(&s, loan_id), START);
}

#[test]
fn documents_cap_at_sixteen_with_the_evidence_on_top() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10));
    for n in 1..MAX_DOCS_PER_RECORD {
        s.registry
            .add_doc(&s.agent, &record_id, &DocKind::Inspection, &h(e, n as u8));
    }
    assert_eq!(
        s.registry.record(&record_id).docs.len(),
        MAX_DOCS_PER_RECORD
    );
    assert_eq!(
        s.registry
            .try_add_doc(&s.agent, &record_id, &DocKind::Other, &h(e, 1)),
        Err(Ok(err(SecurityRegistryError::TooManyDocs)))
    );

    // A full list never blocks perfection or enforcement.
    perfect(&s, record_id);
    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &record_id);
    mark_enforced(&s, record_id);
    let docs = s.registry.record(&record_id).docs;
    assert_eq!(docs.len(), MAX_DOCS_PER_RECORD + 2);
    assert_eq!(docs.get(16).unwrap().kind, DocKind::Perfection);
    assert_eq!(
        docs.get(17).unwrap(),
        Doc {
            kind: DocKind::Proceeds,
            sha256: h(e, 13),
        }
    );
}

#[test]
fn attest_needs_an_active_record() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10));
    let wrong_status = Err(Ok(err(SecurityRegistryError::WrongRecordStatus)));
    assert_eq!(s.registry.try_attest(&s.agent, &record_id), wrong_status);

    perfect(&s, record_id);
    let other_agent = Address::generate(e);
    s.access_manager.grant_role(
        &Symbol::new(e, "SECURITY_AGENT"),
        &other_agent,
        &0,
        &s.admin,
    );
    e.ledger().set_timestamp(START + 7 * DAY);
    s.registry.attest(&other_agent, &record_id);
    let record = s.registry.record(&record_id);
    assert_eq!(record.attested_by, Some(other_agent));
    assert_eq!(record.attested_at, START + 7 * DAY);
    assert_eq!(record.perfected_at, START);

    s.registry.release_with_consent(&record_id, &h(e, 14));
    assert_eq!(s.registry.try_attest(&s.agent, &record_id), wrong_status);
}

// ################## handover ##################

/// Steps 5 and 6 of the doc's example: the B/L hands over to the warehouse
/// pledge, which hands over to the receivable.
#[test]
fn handover_moves_the_lot_to_the_new_record() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, bl_id, 10_000);
    let lot_id = s.registry.record(&bl_id).lot_id;

    e.ledger().set_timestamp(START + DAY);
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    handover(&s, bl_id, warehouse);
    assert!(emitted(
        &s,
        event::RecordHandedOver {
            loan_id,
            from_record_id: bl_id,
            to_record_id: warehouse,
            evidence_hash: h(e, 12),
        }
    ));

    let from = s.registry.record(&bl_id);
    let to = s.registry.record(&warehouse);
    assert_eq!(from.status, RecordStatus::Released);
    assert_eq!(to.status, RecordStatus::Active);
    assert_eq!(to.perfected_at, START + DAY);
    assert_eq!(to.attested_at, START + DAY);
    assert_eq!(to.attested_by, Some(s.agent.clone()));
    assert_eq!(to.docs.last().unwrap().kind, DocKind::Perfection);
    // Same commodity and unit: the B/L's mark carries over, with its time.
    assert_eq!(to.mark, from.mark);
    assert_eq!(s.registry.records(&loan_id), vec![e, to]);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_984_000 * UNIT);

    // To the receivable: a USD record keeps its par mark.
    let receivable = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );
    handover(&s, warehouse, receivable);
    let mark = s.registry.record(&receivable).mark.get(0).unwrap();
    assert_eq!(mark.benchmark, Symbol::new(e, "PAR"));
    assert_eq!(s.registry.collateral_value(&loan_id), 10_500_000 * UNIT);
}

#[test]
fn handover_rejections() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    let lot_id = s.registry.record(&bl_id).lot_id;
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    let other_lot = register(&s, loan_id, 0, &bl(e, 10));
    let insurance = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    let rejects = |from: u32, to: u32, error: SecurityRegistryError| {
        assert_eq!(
            s.registry.try_handover(&s.agent, &from, &to, &h(e, 12)),
            Err(Ok(err(error)))
        );
    };

    rejects(bl_id, other_lot, SecurityRegistryError::WrongLot);
    rejects(warehouse, bl_id, SecurityRegistryError::WrongRecordStatus);
    rejects(bl_id, bl_id, SecurityRegistryError::WrongRecordStatus);
    rejects(bl_id, insurance, SecurityRegistryError::NotCounting);
    perfect(&s, insurance);
    rejects(insurance, warehouse, SecurityRegistryError::NotCounting);
    rejects(bl_id, 99, SecurityRegistryError::NonExistentRecord);

    // Flagged by an inspection: the Risk Council must resolve it first.
    e.as_contract(&s.registry.address, || {
        let mut record = storage::get_record(e, bl_id);
        record.flagged_by = 1;
        storage::set_record(e, &record);
    });
    rejects(bl_id, warehouse, SecurityRegistryError::Flagged);
}

// ################## release ##################

#[test]
fn release_closes_any_open_record_for_good() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // $10,000,000 of cash cover keeps LTV at 60 % whatever is released.
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 10_000_000),
    );
    let pending = register(&s, loan_id, 0, &bl(e, 10));
    let active_bl = active(&s, loan_id, &bl(e, 10));
    let enforced = active(&s, loan_id, &bl(e, 10));
    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &enforced);

    for record_id in [pending, active_bl, enforced] {
        release(&s, record_id);
        assert!(emitted(
            &s,
            event::RecordReleased {
                loan_id,
                record_id,
                reason_hash: h(e, 10),
                by_consent: false,
            }
        ));
        assert_eq!(s.registry.record(&record_id).status, RecordStatus::Released);
        assert_eq!(
            s.registry.try_release(&s.agent, &record_id, &h(e, 10)),
            Err(Ok(err(SecurityRegistryError::WrongRecordStatus)))
        );
    }
    assert_eq!(s.registry.records(&loan_id).len(), 1);
    assert_eq!(
        s.registry.try_record(&99),
        Err(Ok(err(SecurityRegistryError::NonExistentRecord)))
    );
}

#[test]
fn release_needs_room_under_the_advance_ratio() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, bl_id, 10_000);
    let lot_id = s.registry.record(&bl_id).lot_id;
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );

    // $6,000,000 against the B/L's $10,000,000 alone: 60 %.
    release(&s, cash);
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );
    // Copper at $7,000: 75 % with the cash, 85.7 % without it.
    revalue(&s, bl_id, 7_000);
    assert_eq!(margin_call_at(&s, loan_id), 0);
    let too_high = Err(Ok(err(SecurityRegistryError::LtvTooHigh)));
    assert_eq!(s.registry.try_release(&s.agent, &cash, &h(e, 10)), too_high);
    assert_eq!(
        s.registry.try_release(&s.agent, &bl_id, &h(e, 10)),
        too_high
    );

    // Insurance and pending records are always free.
    let insurance = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    perfect(&s, insurance);
    release(&s, insurance);
    let pending = register(&s, loan_id, 0, &bl(e, 10));
    release(&s, pending);

    // The Risk Council may release anything open: 85.7 % opens a margin call.
    s.registry.release_with_consent(&cash, &h(e, 14));
    assert!(emitted(
        &s,
        event::RecordReleased {
            loan_id,
            record_id: cash,
            reason_hash: h(e, 14),
            by_consent: true,
        }
    ));
    assert_eq!(margin_call_at(&s, loan_id), START);
    assert_eq!(
        s.registry.try_release_with_consent(&cash, &h(e, 14)),
        Err(Ok(err(SecurityRegistryError::WrongRecordStatus)))
    );

    // Repaid: nothing outstanding, the agent releases the rest.
    repay_all(&s, loan_id);
    release(&s, bl_id);
    assert_eq!(s.registry.records(&loan_id).len(), 0);

    s.env.mock_auths(&[]);
    assert!(s
        .registry
        .try_release_with_consent(&pending, &h(e, 14))
        .is_err());
}

// ################## enforcement / mandate ##################

#[test]
fn enforcement_needs_a_defaulted_loan_and_an_active_record() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let pending = register(&s, loan_id, 0, &bl(e, 10));
    let record_id = active(&s, loan_id, &bl(e, 10));
    let wrong_status = Err(Ok(err(SecurityRegistryError::WrongRecordStatus)));

    assert_eq!(
        s.registry.try_start_enforcement(&s.agent, &record_id),
        Err(Ok(err(SecurityRegistryError::WrongLoanStatus)))
    );
    set_default(&s, loan_id);
    assert_eq!(
        s.registry.try_start_enforcement(&s.agent, &pending),
        wrong_status
    );
    assert_eq!(
        s.registry
            .try_mark_enforced(&s.agent, &record_id, &h(e, 13)),
        wrong_status
    );

    s.registry.start_enforcement(&s.agent, &record_id);
    assert_eq!(
        s.registry.record(&record_id).status,
        RecordStatus::UnderEnforcement
    );
    assert_eq!(s.registry.records(&loan_id).len(), 2);
    mark_enforced(&s, record_id);
    assert!(emitted(
        &s,
        event::RecordEnforced {
            loan_id,
            record_id,
            proceeds_hash: h(e, 13),
        }
    ));
    let record = s.registry.record(&record_id);
    assert_eq!(record.status, RecordStatus::Enforced);
    assert_eq!(record.docs.last().unwrap().kind, DocKind::Proceeds);
    assert_eq!(s.registry.records(&loan_id).len(), 1);
    assert_eq!(
        s.registry
            .try_mark_enforced(&s.agent, &record_id, &h(e, 13)),
        wrong_status
    );
}

/// Enforcing the loss-payee record (an insurance claim) leaves the lot's
/// counted paper counting, and its handover open.
#[test]
fn enforcing_a_non_counting_record_keeps_the_lot() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    let lot_id = s.registry.record(&bl_id).lot_id;
    let insurance = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    perfect(&s, insurance);

    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &insurance);
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    handover(&s, bl_id, warehouse);
    assert_eq!(s.registry.record(&warehouse).status, RecordStatus::Active);
}

/// The agent may release the paper under enforcement while LTV allows, but
/// that does not reopen its lot.
#[test]
fn releasing_the_enforced_record_keeps_the_lot_shut() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // $10,000,000 of cash cover keeps LTV at 60 % without the B/L.
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 10_000_000),
    );
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    let lot_id = s.registry.record(&bl_id).lot_id;
    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &bl_id);
    release(&s, bl_id);

    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 10_000),
    );
    assert_eq!(
        s.registry.try_perfect(&s.agent, &warehouse, &h(e, 9)),
        Err(Ok(err(SecurityRegistryError::LotEnforcementStarted)))
    );
}

/// A USD record under enforcement shuts its lot too: the receivable being
/// collected cannot be replaced by an LC for the same money.
#[test]
fn enforcing_a_usd_record_shuts_its_lot() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let receivable = active(
        &s,
        loan_id,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );
    let lot_id = s.registry.record(&receivable).lot_id;
    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &receivable);

    let lc = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::LcProceeds, 10_500_000),
    );
    assert_eq!(
        s.registry.try_perfect(&s.agent, &lc, &h(e, 9)),
        Err(Ok(err(SecurityRegistryError::LotEnforcementStarted)))
    );
}

#[test]
fn report_mandate_breach_needs_an_open_loan() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    s.registry
        .report_mandate_breach(&s.agent, &loan_id, &h(e, 15));
    assert!(emitted(
        &s,
        event::MandateBreach {
            loan_id,
            evidence_hash: h(e, 15),
        }
    ));
    assert!(s
        .registry
        .try_report_mandate_breach(&s.agent, &99, &h(e, 15))
        .is_err());

    let closed = draw_loan(&s, false);
    loan_call(
        &s,
        "close_loan",
        vec![
            e,
            closed.into_val(e),
            loan_registry::ClosureReason::Cancelled.into_val(e),
        ],
    );
    assert_eq!(
        s.registry
            .try_report_mandate_breach(&s.agent, &closed, &h(e, 15)),
        Err(Ok(err(SecurityRegistryError::LoanClosed)))
    );
}

#[test]
fn agent_writes_stop_while_paused() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let cash = active(&s, loan_id, &usd_record(e, Protection::CashCover, 1_000));
    s.registry.pause(&s.admin);
    assert_eq!(
        s.registry.try_register(&s.agent, &loan_id, &0, &bl(e, 10)),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(
        s.registry.try_pay_down(&s.agent, &cash, &0, &h(e, 15)),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
}

// ################## PAY DOWN ##################

#[test]
fn pay_down_lowers_a_usd_face_and_closes_it_at_zero() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let holder = s.loan_registry.owner_of(&loan_id);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, bl_id, 10_000);
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );
    assert_eq!(s.registry.collateral_value(&loan_id), 11_000_000 * UNIT);

    pay_down(&s, cash, 400_000);
    assert!(emitted(
        &s,
        event::RecordPaidDown {
            loan_id,
            record_id: cash,
            previous_quantity: 1_000_000 * UNIT,
            new_quantity: 400_000 * UNIT,
            evidence_hash: h(e, 15),
        }
    ));
    let record = s.registry.record(&cash);
    assert_eq!(record.status, RecordStatus::Active);
    assert_eq!(record.reference_quantity, 400_000 * UNIT);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_400_000 * UNIT);

    pay_down(&s, cash, 0);
    assert!(emitted(
        &s,
        event::RecordPaidDown {
            loan_id,
            record_id: cash,
            previous_quantity: 400_000 * UNIT,
            new_quantity: 0,
            evidence_hash: h(e, 15),
        }
    ));
    assert!(emitted(
        &s,
        event::RecordReleased {
            loan_id,
            record_id: cash,
            reason_hash: h(e, 15),
            by_consent: false,
        }
    ));
    assert!(emitted(
        &s,
        Burn {
            from: holder.clone(),
            token_id: cash,
        }
    ));
    let record = s.registry.record(&cash);
    assert_eq!(record.status, RecordStatus::Released);
    assert_eq!(record.reference_quantity, 0);
    assert_eq!(s.registry.records(&loan_id).len(), 1);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);
}

#[test]
fn pay_down_rejections() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let r = &s.registry;
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    let lot_id = r.record(&bl_id).lot_id;
    let receivable = active(
        &s,
        loan_id,
        &usd_record(e, Protection::AssignedReceivable, 1_000_000),
    );
    let pending = register(
        &s,
        loan_id,
        0,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );
    let insurance = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::InsuranceLossPayee, 1_000_000),
    );
    perfect(&s, insurance);
    let pending_bl = register(&s, loan_id, 0, &bl(e, 10));

    let try_pay_down = |record_id: u32, new_quantity: i128| {
        r.try_pay_down(&s.agent, &record_id, &new_quantity, &h(e, 15))
            .err()
    };
    let fails = |error| Some(Ok(err(error)));
    assert_eq!(
        try_pay_down(bl_id, 0),
        fails(SecurityRegistryError::NotUsdRecord)
    );
    // The kind comes before the status: a B/L can never be paid down, so a
    // pending one is not told to wait for perfection.
    assert_eq!(
        try_pay_down(pending_bl, 0),
        fails(SecurityRegistryError::NotUsdRecord)
    );
    assert_eq!(
        try_pay_down(insurance, 0),
        fails(SecurityRegistryError::NotCounting)
    );
    assert_eq!(
        try_pay_down(pending, 0),
        fails(SecurityRegistryError::WrongRecordStatus)
    );
    // The new face must be below the old one and not negative.
    for new_quantity in [1_000_000 * UNIT, 1_000_001 * UNIT, -1] {
        assert_eq!(
            try_pay_down(receivable, new_quantity),
            fails(SecurityRegistryError::InvalidQuantity)
        );
    }
    // A resubmitted call does not apply twice.
    pay_down(&s, receivable, 600_000);
    assert_eq!(
        try_pay_down(receivable, 600_000 * UNIT),
        fails(SecurityRegistryError::InvalidQuantity)
    );
    pay_down(&s, receivable, 0);
    assert_eq!(
        try_pay_down(receivable, 0),
        fails(SecurityRegistryError::WrongRecordStatus)
    );
}

/// The audit finding's first example (Certora, 27 Nov 2026), with the
/// receivable paid down before the repayment is booked: the margin call keeps
/// its day-7 deadline.
#[test]
fn paying_down_the_receivable_first_keeps_the_call_and_its_deadline() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let receivable = active(
        &s,
        loan_id,
        &usd_record(e, Protection::AssignedReceivable, 6_500_000),
    );
    // $6,000,000 / $6,500,000: 92.31 %.
    assert_eq!(margin_call_at(&s, loan_id), START);
    assert_eq!(default_breach_at(&s, loan_id), START);

    // Day 1: the buyer pays $850,000.
    s.env.ledger().set_timestamp(START + DAY);
    pay_down(&s, receivable, 5_650_000);
    repay_principal(&s, loan_id, 850_000);
    s.registry.check_coverage(&loan_id);

    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(detail.value, 5_650_000 * UNIT);
    assert_eq!(detail.debt, 5_150_000 * UNIT as u128);
    assert_eq!(detail.ltv_bps, 9_116);
    assert_eq!(detail.margin_call_at, START);
    assert_eq!(detail.cure_by, START + 7 * DAY);
    assert_eq!(default_breach_at(&s, loan_id), START);
}

/// The audit finding's second example (Certora, 27 Nov 2026), with the cash
/// cover paid down before the repayment is booked: the agent can no longer
/// release goods on money that has already paid the debt.
#[test]
fn paying_down_spent_cash_first_keeps_the_goods_release_honest() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // Bills of lading A (500 t) and B (200 t) at $10,000/t and $1,200,000 of
    // cash cover, each in its own lot: $6,000,000 / $8,200,000 = 73.18 %.
    let bl_a = active(&s, loan_id, &bl(e, 5_000));
    let bl_b = active(&s, loan_id, &bl(e, 2_000));
    revalue(&s, bl_a, 10_000);
    revalue(&s, bl_b, 10_000);
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_200_000),
    );
    assert_eq!(s.registry.coverage_detail(&loan_id).ltv_bps, 7_318);
    assert_eq!(margin_call_at(&s, loan_id), 0);

    // In between, the cash is neither security nor repaid: $6,000,000 /
    // $7,000,000 = 85.72 % opens a margin call, cured once the repayment is
    // booked and checked.
    pay_down(&s, cash, 0);
    assert_eq!(margin_call_at(&s, loan_id), START);
    repay_principal(&s, loan_id, 1_200_000);
    s.registry.check_coverage(&loan_id);
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(s.registry.coverage_detail(&loan_id).ltv_bps, 6_858);

    // $4,800,000 / $5,000,000 without B: 96 %.
    assert_eq!(
        s.registry.try_release(&s.agent, &bl_b, &h(e, 10)),
        Err(Ok(err(SecurityRegistryError::LtvTooHigh)))
    );
}

/// Cash cover applied to a loan that stays under-secured: `release` keeps
/// the spent record (LTV without it is above the advance ratio), but
/// `pay_down` retires it at once, without the Risk Council.
#[test]
fn pay_down_retires_spent_cash_that_release_cannot() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let a = active(&s, loan_id, &bl(e, 5_000));
    revalue(&s, a, 10_000);
    let c = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_200_000),
    );
    // $6,000,000 / $6,200,000: 96.78 %.
    assert_eq!(margin_call_at(&s, loan_id), START);

    repay_principal(&s, loan_id, 1_200_000);
    assert_eq!(
        s.registry.try_release(&s.agent, &c, &h(e, 10)),
        Err(Ok(err(SecurityRegistryError::LtvTooHigh)))
    );
    pay_down(&s, c, 0);
    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(detail.value, 5_000_000 * UNIT);
    assert_eq!(detail.ltv_bps, 9_600);
    assert_eq!(detail.margin_call_at, START);
    assert_eq!(default_breach_at(&s, loan_id), START);
}

// ################## NFT ##################

#[test]
fn each_record_is_a_soulbound_nft_of_the_loans_holder() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let holder = s.loan_registry.owner_of(&loan_id);
    assert_eq!(
        s.registry.name(),
        String::from_str(e, "Pipeline Security Registry")
    );
    assert_eq!(s.registry.symbol(), String::from_str(e, "PLSR"));

    let bl_id = register(&s, loan_id, 0, &bl(e, 10));
    assert!(emitted(
        &s,
        Mint {
            to: holder.clone(),
            token_id: bl_id,
        }
    ));
    let cash_id = register(&s, loan_id, 0, &usd_record(e, Protection::CashCover, 1_000));
    assert_eq!(s.registry.owner_of(&bl_id), holder);
    assert_eq!(s.registry.owner_of(&cash_id), holder);
    assert_eq!(s.registry.balance(&holder), 2);
    assert_eq!(s.registry.token_uri(&bl_id), String::from_str(e, ""));
    assert_eq!(
        s.registry.try_token_uri(&99),
        Err(Ok(NonFungibleTokenError::NonExistentToken.into()))
    );

    let other = Address::generate(e);
    let non_transferable = Err(Ok(err(SecurityRegistryError::NonTransferable)));
    assert_eq!(
        s.registry.try_transfer(&holder, &other, &bl_id),
        non_transferable
    );
    assert_eq!(
        s.registry
            .try_transfer_from(&other, &holder, &other, &bl_id),
        non_transferable
    );
    assert_eq!(
        s.registry.try_approve(&holder, &other, &bl_id, &1_000),
        non_transferable
    );
    assert_eq!(
        s.registry.try_approve_for_all(&holder, &other, &1_000),
        non_transferable
    );
}

#[test]
fn a_record_that_ends_burns_its_nft() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let holder = s.loan_registry.owner_of(&loan_id);
    // $10,000,000 of cash cover keeps every release under the advance ratio.
    let cash_id = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 10_000_000),
    );
    let released = register(&s, loan_id, 0, &bl(e, 10));
    let handed_over = active(&s, loan_id, &bl(e, 10));
    let lot_id = s.registry.record(&handed_over).lot_id;
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 10),
    );
    let by_consent = register(&s, loan_id, 0, &bl(e, 10));
    let enforced = active(&s, loan_id, &bl(e, 10));
    assert_eq!(s.registry.balance(&holder), 6);

    let burned = |record_id: u32| {
        assert!(emitted(
            &s,
            Burn {
                from: holder.clone(),
                token_id: record_id,
            }
        ));
        assert_eq!(
            s.registry.try_owner_of(&record_id),
            Err(Ok(NonFungibleTokenError::NonExistentToken.into()))
        );
    };
    release(&s, released);
    burned(released);
    handover(&s, handed_over, warehouse);
    burned(handed_over);
    s.registry.release_with_consent(&by_consent, &h(e, 14));
    burned(by_consent);
    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &enforced);
    mark_enforced(&s, enforced);
    burned(enforced);

    // The record stays readable; only the open ones keep a token.
    assert_eq!(s.registry.record(&released).status, RecordStatus::Released);
    assert_eq!(s.registry.owner_of(&cash_id), holder);
    assert_eq!(s.registry.owner_of(&warehouse), holder);
    assert_eq!(s.registry.balance(&holder), 2);
}

// ################## VALUE / LTV / MARGIN CALL ##################

/// The doc's example deal, steps 1 to 7.
#[test]
fn the_example_deal() {
    let s = setup();
    let e = &s.env;

    // 1-2. Terms, then the B/L before Pipeline pays.
    let loan_id = draw_loan(&s, false);
    s.registry.set_terms(&loan_id, &copper_terms());
    let bl_id = register(&s, loan_id, 0, &bl(e, 10_000));
    let lot_id = s.registry.record(&bl_id).lot_id;

    // 3. Pipeline pays; the B/L is Active but has no price yet: no margin
    // call on a stale price.
    s.loan_registry.disburse(&loan_id, &SENIOR);
    perfect(&s, bl_id);
    assert!(emitted(
        &s,
        event::PriceStale {
            loan_id,
            ltv_bps: u32::MAX,
            margin_call_ratio_bps: 8_500,
        }
    ));
    assert_eq!(margin_call_at(&s, loan_id), 0);
    // 1,000 t x $10,000 against $6,000,000: coverage 167 %, LTV 60 %.
    revalue(&s, bl_id, 10_000);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);
    assert_eq!(s.registry.coverage(&loan_id), 16_666);
    assert_eq!(expected_ltv(&s, loan_id, 10_000_000 * UNIT), 6_000);

    // 4. Insurance never counts.
    let insurance = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    perfect(&s, insurance);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);

    // 5. Discharge: handover 1 -> 3, the warehouse pledge on 998.4 t.
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    handover(&s, bl_id, warehouse);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_984_000 * UNIT);

    // 6. Delivered: handover 3 -> 4, the assigned invoice at face.
    let receivable = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );
    handover(&s, warehouse, receivable);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_500_000 * UNIT);
    assert_eq!(
        s.registry.active_records(&loan_id),
        vec![
            e,
            s.registry.record(&insurance),
            s.registry.record(&receivable)
        ]
    );

    // 7. Repaid: records 2 and 4 released.
    repay_all(&s, loan_id);
    release(&s, insurance);
    release(&s, receivable);
    assert_eq!(s.registry.records(&loan_id).len(), 0);
    assert_eq!(s.registry.collateral_value(&loan_id), 0);
    assert_eq!(margin_call_at(&s, loan_id), 0);
}

/// Credit Policy v2.0's example: the pool lends $9,000,000 and a co-lender
/// $1,000,000 pari passu, with $180,000 and $20,000 of interest, against
/// $12,500,000 of security. The loan registry holds only the pool's share;
/// LTV counts both: 81.6 %, not the pool's 73.4 %.
#[test]
fn ltv_and_coverage_count_the_co_lenders_share() {
    let s = setup();
    let e = &s.env;
    let loan_id = co_lent_loan(&s);
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::AssignedReceivable, 12_500_000),
    );
    s.loan_registry.disburse(&loan_id, &POOL_SHARE);
    loan_call(
        &s,
        "adjust_interest",
        vec![
            e,
            loan_id.into_val(e),
            (180_000 * UNIT).into_val(e),
            h(e, 18).into_val(e),
        ],
    );
    s.registry.check_coverage(&loan_id);

    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(detail.debt, 10_200_000 * UNIT as u128);
    assert_eq!(detail.ltv_bps, 8_160);
    assert_eq!(detail.coverage_bps, 12_254);
    assert_eq!(s.registry.coverage(&loan_id), 12_254);
    assert_eq!(detail.margin_call_at, 0);
}

/// $10,000,000 against $11,500,000 is 87 %, above the 85 % margin-call ratio,
/// though the pool's $9,000,000 alone would be 78.3 %.
#[test]
fn a_margin_call_opens_on_the_whole_facilitys_ltv() {
    let s = setup();
    let e = &s.env;
    let loan_id = co_lent_loan(&s);
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::AssignedReceivable, 11_500_000),
    );
    s.loan_registry.disburse(&loan_id, &POOL_SHARE);
    s.registry.check_coverage(&loan_id);
    assert!(emitted(
        &s,
        event::MarginCall {
            loan_id,
            ltv_bps: 8_696,
            margin_call_ratio_bps: 8_500,
            cure_by: START + 7 * DAY,
        }
    ));
}

#[test]
fn release_needs_room_under_the_advance_ratio_for_the_whole_facility() {
    let s = setup();
    let e = &s.env;
    let loan_id = co_lent_loan(&s);
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::AssignedReceivable, 12_000_000),
    );
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );
    s.loan_registry.disburse(&loan_id, &POOL_SHARE);

    // Without the cash, $10,000,000 against $12,000,000: 83.3 %, though the
    // pool's $9,000,000 alone would be 75 %.
    assert_eq!(
        s.registry.try_release(&s.agent, &cash, &h(e, 10)),
        Err(Ok(err(SecurityRegistryError::LtvTooHigh)))
    );

    // Another $500,000 of cash leaves 80 % without it.
    active(&s, loan_id, &usd_record(e, Protection::CashCover, 500_000));
    release(&s, cash);
}

/// The doc's margin call: copper at $7,000 after 30 days, cured with cash
/// cover back to the advance ratio.
#[test]
fn margin_call_opens_above_the_margin_call_ratio_and_cures_at_the_advance_ratio() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let warehouse = active(
        &s,
        loan_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    revalue(&s, warehouse, 10_000);
    assert_eq!(margin_call_at(&s, loan_id), 0);

    // 998.4 t x $7,000 = $6,988,800 against ~$6,059,138 owed: 86.7 %.
    let day_30 = START + 30 * DAY;
    e.ledger().set_timestamp(day_30);
    let ltv_bps = expected_ltv(&s, loan_id, 6_988_800 * UNIT);
    assert_eq!(ltv_bps, 8_670);
    revalue(&s, warehouse, 7_000);
    assert!(emitted(
        &s,
        event::MarginCall {
            loan_id,
            ltv_bps,
            margin_call_ratio_bps: 8_500,
            cure_by: day_30 + 7 * DAY,
        }
    ));
    assert_eq!(margin_call_at(&s, loan_id), day_30);

    // Between the two ratios (82 % at $7,400) the call stays open.
    revalue(&s, warehouse, 7_400);
    s.registry.check_coverage(&loan_id);
    assert_eq!(margin_call_at(&s, loan_id), day_30);

    // Back to copper at $7,000. The doc's $584,950 of cash cover reaches
    // $7,573,750, but against $6,059,138 rather than the doc's rounded
    // $6,059,000 that is 80.002 %: still above 80 %.
    revalue(&s, warehouse, 7_000);
    active(&s, loan_id, &usd_record(e, Protection::CashCover, 584_950));
    assert_eq!(margin_call_at(&s, loan_id), day_30);
    // A little more cures it.
    let ltv_bps = expected_ltv(&s, loan_id, 7_573_950 * UNIT);
    assert_eq!(ltv_bps, 8_000);
    let top_up = active(&s, loan_id, &usd_record(e, Protection::CashCover, 200));
    assert!(emitted(&s, event::MarginCallCured { loan_id, ltv_bps }));
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(s.registry.record(&top_up).status, RecordStatus::Active);
}

/// A default breach is a signal on top of the margin call: it opens above
/// the default ratio and clears at or below it, changing nothing else.
#[test]
fn a_default_breach_signals_above_the_default_ratio_and_clears_below_it() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, bl_id, 10_000);
    assert_eq!(default_breach_at(&s, loan_id), 0);

    // Copper at $7,000: 85.7 %, a margin call but no breach.
    revalue(&s, bl_id, 7_000);
    assert_eq!(margin_call_at(&s, loan_id), START);
    assert_eq!(default_breach_at(&s, loan_id), 0);

    // Ten days on, copper at $6,500: ~92.6 %, above the 90 % default ratio.
    let day_10 = START + 10 * DAY;
    e.ledger().set_timestamp(day_10);
    let ltv_bps = expected_ltv(&s, loan_id, 6_500_000 * UNIT);
    revalue(&s, bl_id, 6_500);
    assert!(emitted(
        &s,
        event::DefaultBreach {
            loan_id,
            ltv_bps,
            default_ratio_bps: 9_000,
        }
    ));
    assert_eq!(default_breach_at(&s, loan_id), day_10);
    assert_eq!(margin_call_at(&s, loan_id), START);

    // Lower still: the breach keeps its time and signals nothing new.
    e.ledger().set_timestamp(day_10 + DAY);
    revalue(&s, bl_id, 6_000);
    assert_eq!(default_breach_at(&s, loan_id), day_10);
    assert!(!emitted(
        &s,
        event::DefaultBreach {
            loan_id,
            ltv_bps: expected_ltv(&s, loan_id, 6_000_000 * UNIT),
            default_ratio_bps: 9_000,
        }
    ));

    // Back to $7,000: ~86 % clears the breach; the margin call stays open.
    let ltv_bps = expected_ltv(&s, loan_id, 7_000_000 * UNIT);
    revalue(&s, bl_id, 7_000);
    assert!(emitted(
        &s,
        event::DefaultBreachCleared { loan_id, ltv_bps }
    ));
    assert_eq!(default_breach_at(&s, loan_id), 0);
    assert_eq!(margin_call_at(&s, loan_id), START);
}

#[test]
fn a_stale_price_opens_no_margin_call() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let first = active(&s, loan_id, &bl(e, 10_000));
    let second = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, first, 5_000);
    revalue(&s, second, 10_000);
    assert_eq!(margin_call_at(&s, loan_id), 0);

    // Three days on, the second lot drops: LTV ~100 %, but the first lot's
    // price is three days old against a two-day limit.
    let day_3 = START + 3 * DAY;
    e.ledger().set_timestamp(day_3);
    let ltv_bps = expected_ltv(&s, loan_id, 6_000_000 * UNIT);
    revalue(&s, second, 1_000);
    assert!(emitted(
        &s,
        event::PriceStale {
            loan_id,
            ltv_bps,
            margin_call_ratio_bps: 8_500,
        }
    ));
    assert!(emitted(
        &s,
        event::DefaultBreachPriceStale {
            loan_id,
            ltv_bps,
            default_ratio_bps: 9_000,
        }
    ));
    s.registry.check_coverage(&loan_id);
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(default_breach_at(&s, loan_id), 0);
    assert_eq!(s.registry.mark_age(&loan_id), 3 * DAY);

    // A price_stale_after of 0 sets no age limit: the call opens, and the
    // breach with it.
    s.registry.set_terms(
        &loan_id,
        &Terms {
            price_stale_after: 0,
            ..copper_terms()
        },
    );
    assert_eq!(margin_call_at(&s, loan_id), day_3);
    assert_eq!(default_breach_at(&s, loan_id), day_3);
}

/// With a margin call already open there is no `PriceStale`, but a breach
/// held back by a stale price still says so.
#[test]
fn a_stale_price_holding_back_a_default_breach_says_so() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let first = active(&s, loan_id, &bl(e, 10_000));
    let second = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, first, 3_500);
    revalue(&s, second, 3_500);
    // $6,000,000 against $7,000,000: 85.7 %, a margin call but no breach.
    assert_eq!(margin_call_at(&s, loan_id), START);
    assert_eq!(default_breach_at(&s, loan_id), 0);

    // Three days on, the second lot drops to $2,000: ~109 %, but the first
    // lot's price is three days old against a two-day limit.
    let day_3 = START + 3 * DAY;
    e.ledger().set_timestamp(day_3);
    let ltv_bps = expected_ltv(&s, loan_id, 5_500_000 * UNIT);
    revalue(&s, second, 2_000);
    assert!(emitted(
        &s,
        event::DefaultBreachPriceStale {
            loan_id,
            ltv_bps,
            default_ratio_bps: 9_000,
        }
    ));
    assert_eq!(default_breach_at(&s, loan_id), 0);

    // A fresh price on the first lot signals the breach.
    revalue(&s, first, 3_500);
    assert!(emitted(
        &s,
        event::DefaultBreach {
            loan_id,
            ltv_bps,
            default_ratio_bps: 9_000,
        }
    ));
    assert_eq!(default_breach_at(&s, loan_id), day_3);
}

#[test]
fn separate_lots_add_up_and_enforcement_stops_counting() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let first = active(&s, loan_id, &bl(e, 5_000));
    let second = active(&s, loan_id, &bl(e, 5_000));
    // A prepayment counts at face; insurance never does.
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::Prepayment, 6_000_000),
    );
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    revalue(&s, first, 10_000);
    revalue(&s, second, 10_000);
    assert_eq!(s.registry.collateral_value(&loan_id), 16_000_000 * UNIT);

    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &first);
    assert_eq!(s.registry.collateral_value(&loan_id), 11_000_000 * UNIT);

    // Enforcement shuts `first`'s lot only: new cover in another lot counts.
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );
    assert_eq!(s.registry.collateral_value(&loan_id), 12_000_000 * UNIT);
}

#[test]
fn coverage_is_max_without_debt() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, false);
    s.registry.set_terms(&loan_id, &copper_terms());
    assert_eq!(s.registry.coverage(&loan_id), u32::MAX);
    active(&s, loan_id, &bl(e, 10));
    assert_eq!(s.registry.coverage(&loan_id), u32::MAX);
    assert_eq!(margin_call_at(&s, loan_id), 0);
}

#[test]
fn check_coverage_is_open_to_anyone_but_stops_while_paused() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // No terms: nothing to check, not even the loan.
    s.registry.check_coverage(&99);

    // Debt and no security: LTV is u32::MAX.
    s.env.mock_auths(&[]);
    s.registry.check_coverage(&loan_id);
    assert_eq!(margin_call_at(&s, loan_id), START);

    s.env.mock_all_auths();
    s.registry.pause(&s.admin);
    e.ledger().set_timestamp(START + DAY);
    assert_eq!(
        s.registry.try_check_coverage(&loan_id),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    assert_eq!(s.registry.coverage(&loan_id), 0);
}

#[test]
fn set_terms_keeps_the_contracts_margin_call_and_breach() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, true);
    assert_eq!(
        s.registry.try_terms(&loan_id),
        Err(Ok(err(SecurityRegistryError::NoTerms)))
    );
    s.registry.set_terms(
        &loan_id,
        &Terms {
            margin_call_at: 123,
            default_breach_at: 456,
            ..copper_terms()
        },
    );
    // No security: the call and the breach open now, not at 123 and 456.
    // Everything else is kept as given.
    assert_eq!(
        s.registry.terms(&loan_id),
        Terms {
            margin_call_at: START,
            default_breach_at: START,
            ..copper_terms()
        }
    );

    e.ledger().set_timestamp(START + DAY);
    s.registry.set_terms(&loan_id, &copper_terms());
    assert_eq!(margin_call_at(&s, loan_id), START);
    assert_eq!(default_breach_at(&s, loan_id), START);

    // A prepayment of $8,000,000 counts at face: 75 %, cured and cleared.
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::Prepayment, 8_000_000),
    );
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(default_breach_at(&s, loan_id), 0);

    // New ratios apply at once: all three at 70 % open both, back to the
    // copper terms clears both.
    s.registry.set_terms(
        &loan_id,
        &Terms {
            advance_ratio_bps: 7_000,
            margin_call_ratio_bps: 7_000,
            default_ratio_bps: 7_000,
            ..copper_terms()
        },
    );
    assert_eq!(margin_call_at(&s, loan_id), START + DAY);
    assert_eq!(default_breach_at(&s, loan_id), START + DAY);
    s.registry.set_terms(&loan_id, &copper_terms());
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(default_breach_at(&s, loan_id), 0);
}

#[test]
fn set_terms_rejections() {
    let s = setup();
    let loan_id = draw_loan(&s, true);
    let terms = Terms {
        margin_call_ratio_bps: 7_999,
        ..copper_terms()
    };
    assert_eq!(
        s.registry.try_set_terms(&loan_id, &terms),
        Err(Ok(err(SecurityRegistryError::InvalidRatio)))
    );
    let terms = Terms {
        default_ratio_bps: 8_499,
        ..copper_terms()
    };
    assert_eq!(
        s.registry.try_set_terms(&loan_id, &terms),
        Err(Ok(err(SecurityRegistryError::InvalidRatio)))
    );
    // Equal ratios are allowed.
    s.registry.set_terms(
        &loan_id,
        &Terms {
            margin_call_ratio_bps: 8_000,
            default_ratio_bps: 8_000,
            ..copper_terms()
        },
    );
    assert!(s.registry.try_set_terms(&99, &copper_terms()).is_err());

    s.env.mock_auths(&[]);
    assert!(s.registry.try_set_terms(&loan_id, &copper_terms()).is_err());
}

#[test]
fn revalue_is_keyed_by_record() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, record_id, 10_000);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);

    revalue(&s, record_id, 0);
    assert_eq!(s.registry.collateral_value(&loan_id), 0);
    assert_eq!(
        s.registry
            .try_revalue(&record_id, &-1, &Symbol::new(e, "LME"), &h(e, 1)),
        Err(Ok(err(SecurityRegistryError::InvalidValue)))
    );
    assert_eq!(
        s.registry
            .try_revalue(&99, &1, &Symbol::new(e, "LME"), &h(e, 1)),
        Err(Ok(err(SecurityRegistryError::NonExistentRecord)))
    );

    // A USD record's mark is data only: it stays at face.
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );
    revalue(&s, cash, 2);
    assert_eq!(
        s.registry.record(&cash).mark.get(0).unwrap().value_per_unit,
        2 * UNIT
    );
    assert_eq!(s.registry.collateral_value(&loan_id), 1_000_000 * UNIT);

    s.env.mock_auths(&[]);
    assert!(s
        .registry
        .try_revalue(&record_id, &1, &Symbol::new(e, "LME"), &h(e, 1))
        .is_err());
}

#[test]
fn mark_age_covers_the_counted_goods_records() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    assert_eq!(s.registry.mark_age(&loan_id), 0);

    // A USD record's par mark doesn't age anything.
    active(&s, loan_id, &usd_record(e, Protection::CashCover, 1_000));
    let goods = register(&s, loan_id, 0, &bl(e, 10));
    e.ledger().set_timestamp(START + 3 * DAY);
    assert_eq!(s.registry.mark_age(&loan_id), 0);

    // Pending doesn't count; Active without a mark is as old as can be.
    perfect(&s, goods);
    assert_eq!(s.registry.mark_age(&loan_id), u64::MAX);
    revalue(&s, goods, 10_000);
    e.ledger().set_timestamp(START + 4 * DAY);
    assert_eq!(s.registry.mark_age(&loan_id), DAY);
}

#[test]
fn per_record_state_stays_out_of_instance_storage() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10));
    let lot_id = s.registry.record(&record_id).lot_id;
    let inspection_id = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::LoadingTally, 10),
    );
    s.registry
        .record_extension_consent(&loan_id, &(START + DAY), &h(e, 18));
    // After the inspection, which needs a pending or active record.
    perfect(&s, record_id);
    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &record_id);

    // The instance is loaded on every call: per-record keys would grow it
    // without bound.
    e.as_contract(&s.registry.address, || {
        for key in [
            storage::DataKey::Record(record_id),
            storage::DataKey::SecurityLot(lot_id),
            storage::DataKey::OpenRecords(loan_id),
            storage::DataKey::LoanTerms(loan_id),
            storage::DataKey::Inspection(inspection_id),
            storage::DataKey::RecordInspections(record_id),
            storage::DataKey::LotLatestInspection(lot_id),
            storage::DataKey::LotEnforcementStarted(lot_id),
            storage::DataKey::ExtensionConsents(loan_id),
        ] {
            assert!(!e.storage().instance().has(&key));
            assert!(e.storage().persistent().has(&key));
        }
    });
}

// ################## INSPECTIONS ##################

/// The doc's inspections 1 and 2: the loading check over the B/L, and the
/// discharge survey the warehouse pledge then takes over from.
#[test]
fn the_example_deal_inspections() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, false);
    s.registry.set_terms(&loan_id, &copper_terms());
    let bl_id = register(&s, loan_id, 0, &bl(e, 10_000));
    let lot_id = s.registry.record(&bl_id).lot_id;

    // Loading: SGS weighs 1,000.2 t. An inspection may come before perfection.
    let input = certificate(&s, InspectionKind::LoadingTally, 10_002);
    let loading = enter(&s, bl_id, &input);
    assert_eq!(loading, 1);
    assert!(emitted(
        &s,
        event::InspectionRecorded {
            loan_id,
            record_id: bl_id,
            inspection_id: loading,
            lot_id,
            inspector: s.inspector.clone(),
            kind: InspectionKind::LoadingTally,
        }
    ));
    let entered = s.registry.inspection(&loading);
    assert_eq!(
        entered,
        Inspection {
            inspection_id: 1,
            record_id: bl_id,
            lot_id,
            inspector: s.inspector.clone(),
            kind: InspectionKind::LoadingTally,
            inspected_at: START,
            region: input.region,
            site_hash: input.site_hash,
            quantity: 10_002 * UNIT / 10,
            grade: 0,
            certificate_hash: input.certificate_hash,
            certificate_no: input.certificate_no,
            entered_by: s.operator.clone(),
            entered_at: START,
            approved_by: None,
            approved_at: 0,
            variance_reference_bps: 0,
            variance_previous_bps: 0,
            variance_grade_bps: 0,
        }
    );

    e.ledger().set_timestamp(START + DAY);
    approve(&s, loading);
    assert!(emitted(
        &s,
        event::InspectionApproved {
            loan_id,
            record_id: bl_id,
            inspection_id: loading,
            approved_by: s.second_operator.clone(),
            variance_reference_bps: 2,
            variance_previous_bps: 0,
            variance_grade_bps: 0,
            out_of_tolerance: false,
        }
    ));
    let approved = s.registry.inspection(&loading);
    assert_eq!(approved.approved_by, Some(s.second_operator.clone()));
    assert_eq!(approved.approved_at, START + DAY);

    // More found than the paper says: the paper counts.
    s.loan_registry.disburse(&loan_id, &SENIOR);
    perfect(&s, bl_id);
    revalue(&s, bl_id, 10_000);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);

    // Discharge: 998.4 t, -16 against the B/L, -18 against the loading check
    // (-17.996, rounded), within the 0.5 % tolerance.
    let discharge = inspect(
        &s,
        bl_id,
        &certificate(&s, InspectionKind::DischargeSurvey, 9_984),
    );
    assert!(emitted(
        &s,
        event::InspectionApproved {
            loan_id,
            record_id: bl_id,
            inspection_id: discharge,
            approved_by: s.second_operator.clone(),
            variance_reference_bps: -16,
            variance_previous_bps: -18,
            variance_grade_bps: 0,
            out_of_tolerance: false,
        }
    ));
    assert_eq!(s.registry.record(&bl_id).flagged_by, 0);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_984_000 * UNIT);

    // Handover 1 -> 3: the new paper carries what was found.
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    handover(&s, bl_id, warehouse);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_984_000 * UNIT);

    let entered = s.registry.inspections(&bl_id);
    assert_eq!(
        entered,
        vec![
            e,
            s.registry.inspection(&loading),
            s.registry.inspection(&discharge)
        ]
    );
    assert_eq!(s.registry.inspections(&warehouse).len(), 0);
}

#[test]
fn record_inspection_rejections() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10_000));
    let rejects = |record_id: u32, input: &NewInspection, error: SecurityRegistryError| {
        assert_eq!(
            s.registry
                .try_record_inspection(&s.operator, &record_id, input),
            Err(Ok(err(error)))
        );
    };
    let valid = certificate(&s, InspectionKind::StockCount, 10_000);

    rejects(99, &valid, SecurityRegistryError::NonExistentRecord);
    let cash = active(&s, loan_id, &usd_record(e, Protection::CashCover, 1));
    rejects(cash, &valid, SecurityRegistryError::NotGoodsRecord);
    rejects(
        record_id,
        &NewInspection {
            inspector: Address::generate(e),
            ..valid.clone()
        },
        SecurityRegistryError::NotInspector,
    );
    rejects(
        record_id,
        &NewInspection {
            inspected_at: START + 1,
            ..valid.clone()
        },
        SecurityRegistryError::InvalidInspectionDate,
    );
    rejects(
        record_id,
        &NewInspection {
            quantity: -1,
            ..valid.clone()
        },
        SecurityRegistryError::InvalidQuantity,
    );
    rejects(
        record_id,
        &NewInspection {
            grade: -1,
            ..valid.clone()
        },
        SecurityRegistryError::InvalidQuantity,
    );

    // A record that has ended takes no more inspections.
    let released = register(&s, loan_id, 0, &bl(e, 10));
    release(&s, released);
    rejects(released, &valid, SecurityRegistryError::WrongRecordStatus);
}

#[test]
fn inspections_cap_at_sixty_four_per_record() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10_000));
    let input = certificate(&s, InspectionKind::StockCount, 10_000);
    for _ in 0..64 {
        enter(&s, record_id, &input);
    }
    assert_eq!(
        s.registry
            .try_record_inspection(&s.operator, &record_id, &input),
        Err(Ok(err(SecurityRegistryError::TooManyInspections)))
    );
    assert_eq!(s.registry.inspections(&record_id).len(), 64);
}

#[test]
fn approval_needs_a_second_operator_and_happens_once() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, record_id, 10_000);
    let inspection_id = enter(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 9_000),
    );

    // Unapproved, it neither counts nor flags.
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);
    assert_eq!(s.registry.record(&record_id).flagged_by, 0);

    assert_eq!(
        s.registry
            .try_approve_inspection(&s.operator, &inspection_id),
        Err(Ok(err(SecurityRegistryError::SameOperator)))
    );
    assert_eq!(
        s.registry.try_approve_inspection(&s.second_operator, &99),
        Err(Ok(err(SecurityRegistryError::NonExistentInspection)))
    );
    approve(&s, inspection_id);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_000_000 * UNIT);
    assert_eq!(
        s.registry
            .try_approve_inspection(&s.second_operator, &inspection_id),
        Err(Ok(err(SecurityRegistryError::AlreadyApproved)))
    );
    assert_eq!(
        s.registry.try_inspection(&99),
        Err(Ok(err(SecurityRegistryError::NonExistentInspection)))
    );
}

#[test]
fn operator_calls_need_the_role_without_delay() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10));
    let input = certificate(&s, InspectionKind::LoadingTally, 10);
    let inspection_id = enter(&s, record_id, &input);

    let stranger = Address::generate(e);
    let delayed = Address::generate(e);
    s.access_manager.grant_role(
        &Symbol::new(e, "INSPECTION_OPERATOR"),
        &delayed,
        &DAY,
        &s.admin,
    );
    // An agent never writes inspections.
    let unauthorized = Some(Ok(err(SecurityRegistryError::Unauthorized)));
    for caller in [&stranger, &delayed, &s.agent] {
        assert_eq!(
            s.registry
                .try_record_inspection(caller, &record_id, &input)
                .err(),
            unauthorized
        );
        assert_eq!(
            s.registry
                .try_approve_inspection(caller, &inspection_id)
                .err(),
            unauthorized
        );
    }

    // And an operator never writes records.
    assert_eq!(
        s.registry
            .try_register(&s.operator, &loan_id, &0, &bl(e, 10))
            .err(),
        unauthorized
    );

    s.env.mock_auths(&[]);
    assert!(s
        .registry
        .try_record_inspection(&s.operator, &record_id, &input)
        .is_err());
}

#[test]
fn variances_round_half_away_from_zero_and_saturate() {
    // The doc's -17.996.
    assert_eq!(variance_bps(9_984, 10_002), -18);
    assert_eq!(variance_bps(9_984, 10_000), -16);
    assert_eq!(variance_bps(10_000, 10_000), 0);
    // Exactly half a bp, both ways.
    assert_eq!(variance_bps(20_001, 20_000), 1);
    assert_eq!(variance_bps(19_999, 20_000), -1);
    // Just under half.
    assert_eq!(variance_bps(200_009, 200_000), 0);
    assert_eq!(variance_bps(0, 1_000), -10_000);
    // After a count of nothing: anything found saturates, nothing stays 0.
    assert_eq!(variance_bps(5, 0), i32::MAX);
    assert_eq!(variance_bps(-5, 0), -i32::MAX);
    assert_eq!(variance_bps(0, 0), 0);
    // Too much to fit.
    assert_eq!(variance_bps(i128::MAX, 1), i32::MAX);
    // Nothing to compare against.
    assert_eq!(variance_bps(5, -1), 0);
}

/// Goods that reappear after an approved count of nothing are flagged against
/// that count: the variance saturates.
#[test]
fn a_count_after_a_count_of_nothing_is_compared_with_it() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, record_id, 10_000);

    let empty = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 0),
    );
    assert_eq!(s.registry.record(&record_id).flagged_by, empty);
    s.registry
        .resolve_flag(&record_id, &empty, &FlagOutcome::TopUpRequired, &h(e, 19));
    assert_eq!(s.registry.collateral_value(&loan_id), 0);

    // Still nothing: no change against the last count.
    let still_empty = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 0),
    );
    assert_eq!(s.registry.inspection(&still_empty).variance_previous_bps, 0);
    s.registry.resolve_flag(
        &record_id,
        &still_empty,
        &FlagOutcome::TopUpRequired,
        &h(e, 19),
    );

    // The paper's full quantity is back: within tolerance of the paper, not
    // of the last count.
    let full = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 10_000),
    );
    let inspection = s.registry.inspection(&full);
    assert_eq!(inspection.variance_reference_bps, 0);
    assert_eq!(inspection.variance_previous_bps, i32::MAX);
    assert_eq!(s.registry.record(&record_id).flagged_by, full);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);
}

/// The doc's warehouse count: 970 t instead of 998.4 t, -2.8 % against a 0.5 %
/// limit.
#[test]
fn a_shortfall_flags_the_record_and_counts_at_once() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let warehouse = active(
        &s,
        loan_id,
        &goods_record(e, Protection::WarehousePledge, 9_984),
    );
    revalue(&s, warehouse, 10_000);
    let lot_id = s.registry.record(&warehouse).lot_id;
    let count = inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::StockCount, 9_700),
    );
    assert!(emitted(
        &s,
        event::InspectionApproved {
            loan_id,
            record_id: warehouse,
            inspection_id: count,
            approved_by: s.second_operator.clone(),
            variance_reference_bps: -284,
            variance_previous_bps: 0,
            variance_grade_bps: 0,
            out_of_tolerance: true,
        }
    ));
    assert!(emitted(&s, record_flagged(loan_id, warehouse, count)));
    assert_eq!(s.registry.record(&warehouse).flagged_by, count);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_700_000 * UNIT);

    // A flagged record can't be handed over.
    let receivable = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );
    assert_eq!(
        s.registry
            .try_handover(&s.agent, &warehouse, &receivable, &h(e, 12)),
        Err(Ok(err(SecurityRegistryError::Flagged)))
    );

    // A later breach takes the flag over.
    let lower = inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::StockCount, 9_000),
    );
    assert_eq!(s.registry.record(&warehouse).flagged_by, lower);
}

#[test]
fn tolerances_flag_above_their_limit_in_either_direction() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let flags_on = |tenths: i128| {
        let record_id = register(&s, loan_id, 0, &bl(e, 10_000));
        inspect(
            &s,
            record_id,
            &certificate(&s, InspectionKind::LoadingTally, tenths),
        );
        s.registry.record(&record_id).flagged_by != 0
    };
    assert!(!flags_on(10_050));
    assert!(flags_on(10_051));
    assert!(!flags_on(9_950));
    assert!(flags_on(9_949));

    // Each step within tolerance of the paper, too far from the last count.
    let record_id = register(&s, loan_id, 0, &bl(e, 10_000));
    let count = |tenths: i128| {
        inspect(
            &s,
            record_id,
            &certificate(&s, InspectionKind::StockCount, tenths),
        )
    };
    count(9_950);
    assert_eq!(s.registry.record(&record_id).flagged_by, 0);
    let second = count(10_049);
    let inspection = s.registry.inspection(&second);
    assert_eq!(inspection.variance_reference_bps, 49);
    assert_eq!(inspection.variance_previous_bps, 99);
    assert_eq!(s.registry.record(&record_id).flagged_by, second);
}

#[test]
fn an_assay_measures_grade_only() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, record_id, 10_000);
    inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 9_990),
    );

    // Grade within tolerance, and a quantity nobody reads.
    let assay = inspect(
        &s,
        record_id,
        &NewInspection {
            grade: 995_000_000,
            ..certificate(&s, InspectionKind::SamplingAssay, 1)
        },
    );
    let inspection = s.registry.inspection(&assay);
    assert_eq!(inspection.variance_reference_bps, 0);
    assert_eq!(inspection.variance_previous_bps, 0);
    assert_eq!(inspection.variance_grade_bps, -49);
    assert_eq!(s.registry.record(&record_id).flagged_by, 0);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_990_000 * UNIT);

    // The next count still compares against the count, not the assay.
    let next = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 9_990),
    );
    assert_eq!(s.registry.inspection(&next).variance_previous_bps, 0);

    // Out of grade: flags, and the value stays quantity times price.
    let low_grade = inspect(
        &s,
        record_id,
        &NewInspection {
            grade: 980_000_000,
            ..certificate(&s, InspectionKind::SamplingAssay, 0)
        },
    );
    assert_eq!(s.registry.inspection(&low_grade).variance_grade_bps, -199);
    assert_eq!(s.registry.record(&record_id).flagged_by, low_grade);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_990_000 * UNIT);

    // A clean count doesn't clear the flag: only `resolve_flag` does.
    inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 9_990),
    );
    assert_eq!(s.registry.record(&record_id).flagged_by, low_grade);

    // No grade on the record, or none measured: no grade variance.
    let ungraded = active(
        &s,
        loan_id,
        &NewRecord {
            reference_grade: 0,
            ..bl(e, 10)
        },
    );
    let assay = inspect(
        &s,
        ungraded,
        &NewInspection {
            grade: 980_000_000,
            ..certificate(&s, InspectionKind::SamplingAssay, 0)
        },
    );
    assert_eq!(s.registry.inspection(&assay).variance_grade_bps, 0);
    assert_eq!(s.registry.record(&ungraded).flagged_by, 0);
}

#[test]
fn the_latest_inspection_is_the_newest_by_date() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, record_id, 10_000);

    e.ledger().set_timestamp(START + DAY);
    let newer = certificate(&s, InspectionKind::StockCount, 9_500);
    let older = NewInspection {
        inspected_at: START,
        ..certificate(&s, InspectionKind::StockCount, 9_000)
    };
    let (newer_id, older_id) = (enter(&s, record_id, &newer), enter(&s, record_id, &older));

    // Approved out of order: the older one doesn't take over, and compares
    // against what was the latest when it was approved.
    approve(&s, newer_id);
    approve(&s, older_id);
    assert_eq!(s.registry.collateral_value(&loan_id), 9_500_000 * UNIT);
    let inspection = s.registry.inspection(&older_id);
    assert_eq!(inspection.variance_reference_bps, -1_000);
    assert_eq!(inspection.variance_previous_bps, -526);
    assert_eq!(s.registry.record(&record_id).flagged_by, older_id);
}

#[test]
fn a_lots_latest_inspection_counts_for_its_goods_records_only() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, bl_id, 10_000);
    let lot_id = s.registry.record(&bl_id).lot_id;
    let elsewhere = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, elsewhere, 10_000);
    let survey = inspect(
        &s,
        bl_id,
        &certificate(&s, InspectionKind::DischargeSurvey, 9_000),
    );
    // The other lot is untouched.
    assert_eq!(s.registry.collateral_value(&loan_id), 19_000_000 * UNIT);
    s.registry
        .resolve_flag(&bl_id, &survey, &FlagOutcome::TopUpRequired, &h(e, 19));

    // The paper that takes over can't count more than was found.
    let warehouse = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 10_000),
    );
    handover(&s, bl_id, warehouse);
    assert_eq!(s.registry.collateral_value(&loan_id), 19_000_000 * UNIT);

    // The receivable that takes over the lot stands at face.
    let receivable = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );
    handover(&s, warehouse, receivable);
    assert_eq!(s.registry.collateral_value(&loan_id), 20_500_000 * UNIT);
}

#[test]
fn a_shortfall_can_open_a_margin_call_and_block_a_release() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let warehouse = active(
        &s,
        loan_id,
        &goods_record(e, Protection::WarehousePledge, 10_000),
    );
    revalue(&s, warehouse, 8_000);
    let cash = active(&s, loan_id, &usd_record(e, Protection::CashCover, 500_000));
    assert_eq!(margin_call_at(&s, loan_id), 0);

    // A count of 850 t: $7,300,000 with the cash, 82.2 %, below the call ratio.
    // Without the cash it would be 88.2 %, so the agent can't release it.
    inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::StockCount, 8_500),
    );
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(
        s.registry.try_release(&s.agent, &cash, &h(e, 10)),
        Err(Ok(err(SecurityRegistryError::LtvTooHigh)))
    );

    // A count of 800 t: $6,900,000, 87 %: the approval itself opens the call.
    let ltv_bps = expected_ltv(&s, loan_id, 6_900_000 * UNIT);
    let count = inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::StockCount, 8_000),
    );
    assert!(emitted(
        &s,
        event::MarginCall {
            loan_id,
            ltv_bps,
            margin_call_ratio_bps: 8_500,
            cure_by: START + 7 * DAY,
        }
    ));
    assert_eq!(margin_call_at(&s, loan_id), START);
    assert_eq!(s.registry.record(&warehouse).flagged_by, count);
}

// ################## FLAGS FOLLOW THE COUNT ##################

/// A lot with a B/L of 1,000 t at $10,000 that counts, and a warehouse receipt
/// of 1,000 t waiting to take over. Returns `(B/L, receipt)`.
fn lot_before_handover(s: &Setup, loan_id: u32) -> (u32, u32) {
    let e = &s.env;
    let bl_id = active(s, loan_id, &bl(e, 10_000));
    revalue(s, bl_id, 10_000);
    let lot_id = s.registry.record(&bl_id).lot_id;
    let warehouse = register(
        s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 10_000),
    );
    (bl_id, warehouse)
}

/// Hands the lot over from the B/L to the receipt, then approves
/// `inspection_id`, entered for the B/L before.
fn approve_after_handover(s: &Setup, bl_id: u32, warehouse: u32, inspection_id: u32) {
    handover(s, bl_id, warehouse);
    approve(s, inspection_id);
}

fn record_flagged(loan_id: u32, record_id: u32, inspection_id: u32) -> event::RecordFlagged {
    event::RecordFlagged {
        loan_id,
        record_id,
        inspection_id,
    }
}

/// An assay at 98.00 % against the 99.99 % reference: -199 bps against a 1 %
/// limit.
fn low_grade_assay(s: &Setup) -> NewInspection {
    NewInspection {
        grade: 980_000_000,
        ..certificate(s, InspectionKind::SamplingAssay, 1)
    }
}

/// A count entered for the B/L is approved after the papers changed. The count
/// values the warehouse receipt, so the receipt takes the flag, not the
/// released B/L.
#[test]
fn a_count_approved_after_a_handover_flags_the_new_paper() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    let count = enter(
        &s,
        bl_id,
        &certificate(&s, InspectionKind::StockCount, 6_000),
    );
    approve_after_handover(&s, bl_id, warehouse, count);
    assert!(emitted(
        &s,
        event::InspectionApproved {
            loan_id,
            record_id: bl_id,
            inspection_id: count,
            approved_by: s.second_operator.clone(),
            variance_reference_bps: -4_000,
            variance_previous_bps: 0,
            variance_grade_bps: 0,
            out_of_tolerance: true,
        }
    ));
    assert!(emitted(&s, record_flagged(loan_id, warehouse, count)));
    assert!(!emitted(&s, record_flagged(loan_id, bl_id, count)));
    assert_eq!(s.registry.record(&bl_id).flagged_by, 0);
    assert_eq!(s.registry.record(&warehouse).flagged_by, count);

    // 600 t x $10,000: the value, now shown as flagged too.
    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(detail.value, 6_000_000 * UNIT);
    assert_eq!(detail.flagged_value, 6_000_000 * UNIT);
    assert_eq!(margin_call_at(&s, loan_id), START);

    // The papers can't change again until the Risk Council rules on the
    // record that counts; the released B/L has nothing to resolve.
    let next = register(
        &s,
        loan_id,
        s.registry.record(&warehouse).lot_id,
        &goods_record(e, Protection::CollateralManagement, 10_000),
    );
    assert_eq!(
        s.registry
            .try_handover(&s.agent, &warehouse, &next, &h(e, 12)),
        Err(Ok(err(SecurityRegistryError::Flagged)))
    );
    assert_eq!(
        s.registry
            .try_resolve_flag(&bl_id, &count, &FlagOutcome::Accepted, &h(e, 19)),
        Err(Ok(err(SecurityRegistryError::WrongRecordStatus)))
    );
    s.registry
        .resolve_flag(&warehouse, &count, &FlagOutcome::Accepted, &h(e, 19));
    assert_eq!(s.registry.record(&warehouse).reference_quantity, 600 * UNIT);
    handover(&s, warehouse, next);
}

/// A count entered for the paper still waiting to take over values the paper
/// that counts, so it flags both.
#[test]
fn a_count_for_a_pending_paper_flags_the_counted_one_too() {
    let s = setup();
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    let survey = inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::DischargeSurvey, 6_000),
    );
    for record_id in [warehouse, bl_id] {
        assert!(emitted(&s, record_flagged(loan_id, record_id, survey)));
    }
    assert_eq!(s.registry.record(&warehouse).flagged_by, survey);
    assert_eq!(s.registry.record(&bl_id).flagged_by, survey);
    assert_eq!(
        s.registry.coverage_detail(&loan_id).flagged_value,
        6_000_000 * UNIT
    );

    // Releasing the pending paper leaves the flag on the one that counts.
    release(&s, warehouse);
    assert_eq!(s.registry.record(&bl_id).flagged_by, survey);
    assert_eq!(
        s.registry.coverage_detail(&loan_id).flagged_value,
        6_000_000 * UNIT
    );
}

/// Goods found again after a count of nothing, by a count entered for the
/// pending paper, flag the counted one too, which blocks the handover until
/// the Risk Council settles it.
#[test]
fn goods_found_after_a_count_of_nothing_block_the_handover() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    let empty = inspect(&s, bl_id, &certificate(&s, InspectionKind::StockCount, 0));
    s.registry
        .resolve_flag(&bl_id, &empty, &FlagOutcome::TopUpRequired, &h(e, 19));
    assert_eq!(s.registry.record(&bl_id).flagged_by, 0);
    assert_eq!(s.registry.collateral_value(&loan_id), 0);

    let found = inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::StockCount, 10_000),
    );
    assert!(emitted(
        &s,
        event::InspectionApproved {
            loan_id,
            record_id: warehouse,
            inspection_id: found,
            approved_by: s.second_operator.clone(),
            variance_reference_bps: 0,
            variance_previous_bps: i32::MAX,
            variance_grade_bps: 0,
            out_of_tolerance: true,
        }
    ));
    assert!(emitted(&s, record_flagged(loan_id, bl_id, found)));
    assert!(emitted(&s, record_flagged(loan_id, warehouse, found)));
    assert_eq!(s.registry.record(&bl_id).flagged_by, found);
    assert_eq!(s.registry.record(&warehouse).flagged_by, found);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);
    assert_eq!(
        s.registry
            .try_handover(&s.agent, &bl_id, &warehouse, &h(e, 12)),
        Err(Ok(err(SecurityRegistryError::Flagged)))
    );

    // Settled: the paper's reference stands, and the handover goes through.
    s.registry
        .resolve_flag(&bl_id, &found, &FlagOutcome::Accepted, &h(e, 19));
    assert_eq!(s.registry.record(&bl_id).reference_quantity, 1_000 * UNIT);
    handover(&s, bl_id, warehouse);
    // The receipt keeps its own flag, for the Risk Council to settle.
    assert_eq!(s.registry.record(&warehouse).flagged_by, found);
}

/// Papers of one lot can state different quantities: the counted one is
/// measured against its own.
#[test]
fn the_counted_paper_is_measured_against_its_own_reference() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);

    // The receipt states the 600 t that arrived: only the B/L is short.
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, bl_id, 10_000);
    let lot_id = s.registry.record(&bl_id).lot_id;
    let receipt = register(
        &s,
        loan_id,
        lot_id,
        &goods_record(e, Protection::WarehousePledge, 6_000),
    );
    let survey = inspect(
        &s,
        receipt,
        &certificate(&s, InspectionKind::DischargeSurvey, 6_000),
    );
    assert!(emitted(
        &s,
        event::InspectionApproved {
            loan_id,
            record_id: receipt,
            inspection_id: survey,
            approved_by: s.second_operator.clone(),
            variance_reference_bps: 0,
            variance_previous_bps: 0,
            variance_grade_bps: 0,
            out_of_tolerance: false,
        }
    ));
    assert!(emitted(&s, record_flagged(loan_id, bl_id, survey)));
    assert_eq!(s.registry.record(&receipt).flagged_by, 0);
    assert_eq!(s.registry.record(&bl_id).flagged_by, survey);

    // A receipt that overstates: only the receipt is off.
    let other_bl = active(&s, loan_id, &bl(e, 10_000));
    let other_lot = s.registry.record(&other_bl).lot_id;
    let overstated = register(
        &s,
        loan_id,
        other_lot,
        &goods_record(e, Protection::WarehousePledge, 12_000),
    );
    let count = inspect(
        &s,
        overstated,
        &certificate(&s, InspectionKind::StockCount, 10_000),
    );
    assert_eq!(s.registry.record(&overstated).flagged_by, count);
    assert_eq!(s.registry.record(&other_bl).flagged_by, 0);
}

/// A receivable that took the lot over stands at face and never reads a
/// count, so a count approved late leaves it alone: accepting a flag on it
/// would make the tonnage its face amount.
#[test]
fn a_count_never_flags_a_counted_receivable() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let warehouse = active(
        &s,
        loan_id,
        &goods_record(e, Protection::WarehousePledge, 10_000),
    );
    revalue(&s, warehouse, 10_000);
    let lot_id = s.registry.record(&warehouse).lot_id;
    let receivable = register(
        &s,
        loan_id,
        lot_id,
        &usd_record(e, Protection::AssignedReceivable, 10_500_000),
    );

    let count = enter(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::StockCount, 6_000),
    );
    handover(&s, warehouse, receivable);
    approve(&s, count);
    for record_id in [receivable, warehouse] {
        assert!(!emitted(&s, record_flagged(loan_id, record_id, count)));
    }
    let record = s.registry.record(&receivable);
    assert_eq!(record.flagged_by, 0);
    assert_eq!(record.reference_quantity, 10_500_000 * UNIT);
    assert_eq!(s.registry.record(&warehouse).flagged_by, 0);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_500_000 * UNIT);
}

/// Only a count that becomes the lot's latest values the counted paper: an
/// older count, or an assay, flags only the paper it was entered for.
#[test]
fn only_the_lots_latest_count_flags_the_counted_paper() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    e.ledger().set_timestamp(START + DAY);
    inspect(
        &s,
        bl_id,
        &certificate(&s, InspectionKind::StockCount, 10_000),
    );
    let older = inspect(
        &s,
        warehouse,
        &NewInspection {
            inspected_at: START,
            ..certificate(&s, InspectionKind::StockCount, 6_000)
        },
    );
    assert_eq!(s.registry.record(&warehouse).flagged_by, older);
    assert_eq!(s.registry.record(&bl_id).flagged_by, 0);
    assert_eq!(s.registry.collateral_value(&loan_id), 10_000_000 * UNIT);

    let assay = inspect(&s, warehouse, &low_grade_assay(&s));
    assert_eq!(s.registry.record(&warehouse).flagged_by, assay);
    assert_eq!(s.registry.record(&bl_id).flagged_by, 0);
}

/// An assay of a paper closed since entry flags the paper that counts now, as
/// it would have flagged the closed one before the handover: the papers can't
/// change again until the Risk Council rules.
#[test]
fn an_assay_of_a_paper_closed_since_entry_flags_the_counted_one() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    let assay = enter(&s, bl_id, &low_grade_assay(&s));
    approve_after_handover(&s, bl_id, warehouse, assay);
    assert!(emitted(&s, record_flagged(loan_id, warehouse, assay)));
    assert!(!emitted(&s, record_flagged(loan_id, bl_id, assay)));
    assert_eq!(s.registry.record(&warehouse).flagged_by, assay);
    assert_eq!(s.registry.record(&bl_id).flagged_by, 0);

    let next = register(
        &s,
        loan_id,
        s.registry.record(&warehouse).lot_id,
        &goods_record(e, Protection::CollateralManagement, 10_000),
    );
    assert_eq!(
        s.registry
            .try_handover(&s.agent, &warehouse, &next, &h(e, 12)),
        Err(Ok(err(SecurityRegistryError::Flagged)))
    );
}

/// A count of a paper closed since entry, right on quantity and off on grade,
/// flags the paper that counts now.
#[test]
fn an_off_grade_count_of_a_paper_closed_since_entry_flags_the_counted_one() {
    let s = setup();
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    let count = enter(
        &s,
        bl_id,
        &NewInspection {
            grade: 980_000_000,
            ..certificate(&s, InspectionKind::StockCount, 10_000)
        },
    );
    approve_after_handover(&s, bl_id, warehouse, count);
    assert!(emitted(&s, record_flagged(loan_id, warehouse, count)));
    assert!(!emitted(&s, record_flagged(loan_id, bl_id, count)));
    assert_eq!(s.registry.record(&warehouse).flagged_by, count);
}

/// A 600 t count of a paper closed since entry, dated before the lot's latest
/// 1,000 t: it values nothing, and still flags the paper that counts now.
#[test]
fn an_older_count_of_a_paper_closed_since_entry_flags_the_counted_one() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    e.ledger().set_timestamp(START + DAY);
    inspect(
        &s,
        bl_id,
        &certificate(&s, InspectionKind::StockCount, 10_000),
    );
    let older = enter(
        &s,
        bl_id,
        &NewInspection {
            inspected_at: START,
            ..certificate(&s, InspectionKind::StockCount, 6_000)
        },
    );
    approve_after_handover(&s, bl_id, warehouse, older);
    assert!(emitted(&s, record_flagged(loan_id, warehouse, older)));
    assert!(!emitted(&s, record_flagged(loan_id, bl_id, older)));
    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(detail.value, 10_000_000 * UNIT);
    assert_eq!(detail.flagged_value, 10_000_000 * UNIT);
}

/// An inspection of a paper closed since entry that is within tolerance flags
/// nothing.
#[test]
fn a_clean_inspection_of_a_paper_closed_since_entry_flags_nothing() {
    let s = setup();
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);

    let clean = enter(
        &s,
        bl_id,
        &NewInspection {
            grade: 999_000_000,
            ..certificate(&s, InspectionKind::StockCount, 10_000)
        },
    );
    approve_after_handover(&s, bl_id, warehouse, clean);
    for record_id in [warehouse, bl_id] {
        assert!(!emitted(&s, record_flagged(loan_id, record_id, clean)));
    }
    assert_eq!(s.registry.record(&warehouse).flagged_by, 0);
}

/// A paper that states no grade has none to compare an assay against, and an
/// assay's quantity is never compared.
#[test]
fn an_ungraded_counted_paper_takes_no_flag_from_an_assay() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 10_000));
    let ungraded = register(
        &s,
        loan_id,
        s.registry.record(&bl_id).lot_id,
        &NewRecord {
            reference_grade: 0,
            ..goods_record(e, Protection::WarehousePledge, 10_000)
        },
    );

    let assay = enter(&s, bl_id, &low_grade_assay(&s));
    approve_after_handover(&s, bl_id, ungraded, assay);
    assert!(!emitted(&s, record_flagged(loan_id, ungraded, assay)));
    assert_eq!(s.registry.record(&ungraded).flagged_by, 0);
}

/// A later breach takes the flag over, whichever paper of the lot it was
/// entered for, an escalated flag included.
#[test]
fn a_later_breach_on_another_paper_takes_the_flag_over() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);
    let first = inspect(
        &s,
        bl_id,
        &certificate(&s, InspectionKind::StockCount, 6_000),
    );
    s.registry
        .resolve_flag(&bl_id, &first, &FlagOutcome::Escalated, &h(e, 19));
    assert_eq!(s.registry.record(&bl_id).flagged_by, first);

    // Back to 1,000 t: right against both papers, +6,667 against the last
    // count.
    let survey = inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::DischargeSurvey, 10_000),
    );
    assert_eq!(s.registry.inspection(&survey).variance_previous_bps, 6_667);
    assert_eq!(s.registry.record(&bl_id).flagged_by, survey);
    assert_eq!(s.registry.record(&warehouse).flagged_by, survey);
}

// ################## resolve_flag ##################

/// A flagged record: 1,000 t at $8,000 ($8,000,000 against $6,000,000 owed),
/// counted at `tenths` by the returned inspection.
fn flagged_record(s: &Setup, loan_id: u32, tenths: i128) -> (u32, u32) {
    let e = &s.env;
    let record_id = active(s, loan_id, &bl(e, 10_000));
    revalue(s, record_id, 8_000);
    let inspection_id = inspect(
        s,
        record_id,
        &certificate(s, InspectionKind::StockCount, tenths),
    );
    (record_id, inspection_id)
}

fn flag_resolved(
    e: &Env,
    loan_id: u32,
    record_id: u32,
    inspection_id: u32,
    outcome: FlagOutcome,
) -> event::FlagResolved {
    event::FlagResolved {
        loan_id,
        record_id,
        inspection_id,
        outcome,
        reason_hash: h(e, 19),
    }
}

#[test]
fn accepting_a_flag_updates_the_reference() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (record_id, inspection_id) = flagged_record(&s, loan_id, 9_000);
    assert_eq!(s.registry.collateral_value(&loan_id), 7_200_000 * UNIT);

    s.registry.resolve_flag(
        &record_id,
        &inspection_id,
        &FlagOutcome::Accepted,
        &h(e, 19),
    );
    assert!(emitted(
        &s,
        flag_resolved(e, loan_id, record_id, inspection_id, FlagOutcome::Accepted)
    ));
    let record = s.registry.record(&record_id);
    assert_eq!(record.flagged_by, 0);
    assert_eq!(record.reference_quantity, 900 * UNIT);
    // Grade unmeasured: the reference stays.
    assert_eq!(record.reference_grade, 999_900_000);
    assert_eq!(s.registry.collateral_value(&loan_id), 7_200_000 * UNIT);

    // The next count measures against the new reference.
    let next = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 9_000),
    );
    assert_eq!(s.registry.inspection(&next).variance_reference_bps, 0);
    assert_eq!(s.registry.record(&record_id).flagged_by, 0);

    // Nothing left to resolve.
    assert_eq!(
        s.registry.try_resolve_flag(
            &record_id,
            &inspection_id,
            &FlagOutcome::Accepted,
            &h(e, 19)
        ),
        Err(Ok(err(SecurityRegistryError::NotFlagged)))
    );
}

#[test]
fn accepting_an_assay_updates_the_grade_only() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = active(&s, loan_id, &bl(e, 10_000));
    let assay = inspect(
        &s,
        record_id,
        &NewInspection {
            grade: 980_000_000,
            ..certificate(&s, InspectionKind::SamplingAssay, 1)
        },
    );
    s.registry
        .resolve_flag(&record_id, &assay, &FlagOutcome::Accepted, &h(e, 19));
    let record = s.registry.record(&record_id);
    assert_eq!(record.reference_grade, 980_000_000);
    assert_eq!(record.reference_quantity, 1_000 * UNIT);
    assert_eq!(record.flagged_by, 0);
}

#[test]
fn a_count_of_nothing_cant_be_accepted() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (record_id, count) = flagged_record(&s, loan_id, 0);
    assert_eq!(
        s.registry
            .try_resolve_flag(&record_id, &count, &FlagOutcome::Accepted, &h(e, 19)),
        Err(Ok(err(SecurityRegistryError::InvalidQuantity)))
    );
    s.registry
        .resolve_flag(&record_id, &count, &FlagOutcome::Escalated, &h(e, 19));
    assert_ne!(s.registry.record(&record_id).flagged_by, 0);
}

#[test]
fn top_up_required_opens_a_margin_call_above_the_advance_ratio() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // 900 t x $8,000 = $7,200,000: 83.3 %, between the two ratios.
    let (record_id, inspection_id) = flagged_record(&s, loan_id, 9_000);
    assert_eq!(margin_call_at(&s, loan_id), 0);

    e.ledger().set_timestamp(START + 3 * DAY);
    let ltv_bps = expected_ltv(&s, loan_id, 7_200_000 * UNIT);
    s.registry.resolve_flag(
        &record_id,
        &inspection_id,
        &FlagOutcome::TopUpRequired,
        &h(e, 19),
    );
    assert!(emitted(
        &s,
        event::MarginCall {
            loan_id,
            ltv_bps,
            margin_call_ratio_bps: 8_500,
            cure_by: START + 10 * DAY,
        }
    ));
    assert!(emitted(
        &s,
        flag_resolved(
            e,
            loan_id,
            record_id,
            inspection_id,
            FlagOutcome::TopUpRequired
        )
    ));
    assert_eq!(margin_call_at(&s, loan_id), START + 3 * DAY);
    let record = s.registry.record(&record_id);
    assert_eq!(record.flagged_by, 0);
    // The reference stays: the top-up covers the shortfall.
    assert_eq!(record.reference_quantity, 1_000 * UNIT);
}

#[test]
fn top_up_required_opens_nothing_at_or_below_the_advance_ratio() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // 990 t x $8,000 = $7,920,000: 75.8 %.
    let (record_id, count) = flagged_record(&s, loan_id, 9_900);
    s.registry
        .resolve_flag(&record_id, &count, &FlagOutcome::TopUpRequired, &h(e, 19));
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(s.registry.record(&record_id).flagged_by, 0);
}

#[test]
fn top_up_required_keeps_an_open_margin_call() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // 800 t x $8,000 = $6,400,000: 93.8 %: the approval opened the call.
    let (record_id, count) = flagged_record(&s, loan_id, 8_000);
    assert_eq!(margin_call_at(&s, loan_id), START);

    e.ledger().set_timestamp(START + DAY);
    s.registry
        .resolve_flag(&record_id, &count, &FlagOutcome::TopUpRequired, &h(e, 19));
    assert_eq!(margin_call_at(&s, loan_id), START);
}

#[test]
fn top_up_required_doesnt_wait_for_a_fresh_price() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (record_id, count) = flagged_record(&s, loan_id, 9_000);

    // The price is older than its two-day limit.
    let day_3 = START + 3 * DAY;
    e.ledger().set_timestamp(day_3);
    assert!(s.registry.coverage_detail(&loan_id).price_stale);
    s.registry
        .resolve_flag(&record_id, &count, &FlagOutcome::TopUpRequired, &h(e, 19));
    assert_eq!(margin_call_at(&s, loan_id), day_3);
}

#[test]
fn escalating_keeps_the_flag() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (record_id, inspection_id) = flagged_record(&s, loan_id, 9_000);

    s.registry.resolve_flag(
        &record_id,
        &inspection_id,
        &FlagOutcome::Escalated,
        &h(e, 19),
    );
    assert!(emitted(
        &s,
        flag_resolved(e, loan_id, record_id, inspection_id, FlagOutcome::Escalated)
    ));
    let record = s.registry.record(&record_id);
    assert_eq!(record.flagged_by, inspection_id);
    assert_eq!(record.reference_quantity, 1_000 * UNIT);

    // An escalated flag is settled later on the same inspection.
    s.registry.resolve_flag(
        &record_id,
        &inspection_id,
        &FlagOutcome::Accepted,
        &h(e, 19),
    );
    let record = s.registry.record(&record_id);
    assert_eq!(record.flagged_by, 0);
    assert_eq!(record.reference_quantity, 900 * UNIT);
}

/// A decision names the inspection it was made on, which must be the one
/// flagging the record: one that never flagged it fails.
#[test]
fn a_decision_names_the_inspection_that_flags_the_record() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (record_id, count) = flagged_record(&s, loan_id, 9_000);
    // Another lot's record, flagged by its own count.
    let (_, other_count) = flagged_record(&s, loan_id, 9_000);

    for wrong in [other_count, 0] {
        assert_eq!(
            s.registry
                .try_resolve_flag(&record_id, &wrong, &FlagOutcome::Accepted, &h(e, 19)),
            Err(Ok(err(SecurityRegistryError::FlagChanged)))
        );
    }
    assert_eq!(s.registry.record(&record_id).flagged_by, count);
    s.registry
        .resolve_flag(&record_id, &count, &FlagOutcome::Accepted, &h(e, 19));
    assert_eq!(s.registry.record(&record_id).flagged_by, 0);
}

/// Once a later breach takes the flag over, a decision on the earlier one
/// fails and changes nothing.
#[test]
fn a_decision_fails_once_a_later_breach_takes_the_flag_over() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    // 920 t, -800 bps.
    let (record_id, reviewed) = flagged_record(&s, loan_id, 9_200);
    // 1,300 t, +3,000 bps against the reference.
    let later = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 13_000),
    );
    assert_eq!(s.registry.record(&record_id).flagged_by, later);

    for outcome in [
        FlagOutcome::Accepted,
        FlagOutcome::TopUpRequired,
        FlagOutcome::Escalated,
    ] {
        assert_eq!(
            s.registry
                .try_resolve_flag(&record_id, &reviewed, &outcome, &h(e, 19)),
            Err(Ok(err(SecurityRegistryError::FlagChanged)))
        );
    }
    let record = s.registry.record(&record_id);
    assert_eq!(record.flagged_by, later);
    assert_eq!(record.reference_quantity, 1_000 * UNIT);
    // The count is capped at the reference: 1,000 t x $8,000.
    assert_eq!(s.registry.collateral_value(&loan_id), 8_000_000 * UNIT);

    s.registry
        .resolve_flag(&record_id, &later, &FlagOutcome::Escalated, &h(e, 19));
    assert!(emitted(
        &s,
        flag_resolved(e, loan_id, record_id, later, FlagOutcome::Escalated)
    ));
}

/// An assay out of grade tolerance takes a count's flag over too, and a
/// decision on the count fails instead of adopting the assay's grade.
#[test]
fn a_decision_on_a_count_fails_once_an_assay_takes_the_flag_over() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (record_id, count) = flagged_record(&s, loan_id, 9_200);
    let assay = inspect(&s, record_id, &low_grade_assay(&s));
    assert_eq!(s.registry.record(&record_id).flagged_by, assay);

    assert_eq!(
        s.registry
            .try_resolve_flag(&record_id, &count, &FlagOutcome::Accepted, &h(e, 19)),
        Err(Ok(err(SecurityRegistryError::FlagChanged)))
    );
    let record = s.registry.record(&record_id);
    assert_eq!(record.reference_grade, 999_900_000);
    assert_eq!(record.flagged_by, assay);
}

/// A count of the lot's other paper takes the counted record's flag over too
/// (see `flag_counted_record`), and a decision on the earlier count fails.
#[test]
fn a_decision_fails_once_a_count_of_another_paper_takes_the_flag_over() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (bl_id, warehouse) = lot_before_handover(&s, loan_id);
    // 920 t on the B/L, which counts.
    let reviewed = inspect(
        &s,
        bl_id,
        &certificate(&s, InspectionKind::StockCount, 9_200),
    );
    assert_eq!(s.registry.record(&bl_id).flagged_by, reviewed);
    // 1,300 t on the receipt waiting to take over: the lot's latest count.
    let later = inspect(
        &s,
        warehouse,
        &certificate(&s, InspectionKind::StockCount, 13_000),
    );
    assert_eq!(s.registry.record(&bl_id).flagged_by, later);

    assert_eq!(
        s.registry
            .try_resolve_flag(&bl_id, &reviewed, &FlagOutcome::Accepted, &h(e, 19)),
        Err(Ok(err(SecurityRegistryError::FlagChanged)))
    );
    let record = s.registry.record(&bl_id);
    assert_eq!(record.flagged_by, later);
    assert_eq!(record.reference_quantity, 1_000 * UNIT);
}

/// A RISK_COUNCIL member with the deployed 24-hour delay, `resolve_flag`
/// mapped to the role.
fn council_member(s: &Setup) -> Address {
    let e = &s.env;
    let council = Address::generate(e);
    let risk_council = Symbol::new(e, "RISK_COUNCIL");
    s.access_manager.set_target_function_role(
        &s.registry.address,
        &vec![e, Symbol::new(e, "resolve_flag")],
        &risk_council,
        &s.admin,
    );
    s.access_manager
        .grant_role(&risk_council, &council, &DAY, &s.admin);
    council
}

/// `resolve_flag`'s arguments for a decision on `inspection_id`.
fn decision(e: &Env, record_id: u32, inspection_id: u32, outcome: FlagOutcome) -> Vec<Val> {
    vec![
        e,
        record_id.into_val(e),
        inspection_id.into_val(e),
        outcome.into_val(e),
        h(e, 19).into_val(e),
    ]
}

/// RISK_COUNCIL's members act with a 24-hour delay, and the scheduled
/// operation's id covers the inspection. The audit finding's example (Certora,
/// 18 Nov 2026): the council accepts a 920 t count, and a 1,300 t count takes
/// the flag over an hour later. The scheduled decision fails at execution but stays scheduled: the
/// council cancels it, and a decision on the new count goes through.
#[test]
fn a_scheduled_decision_stays_bound_to_its_inspection() {
    let s = setup();
    let e = &s.env;
    let council = council_member(&s);
    let target = &s.registry.address;
    let resolve_flag = Symbol::new(e, "resolve_flag");

    let loan_id = loan_with_terms(&s);
    let (record_id, reviewed) = flagged_record(&s, loan_id, 9_200);
    let accept_reviewed = decision(e, record_id, reviewed, FlagOutcome::Accepted);
    let (operation_id, _) =
        s.access_manager
            .schedule(target, &resolve_flag, &accept_reviewed, &0, &council);

    e.ledger().set_timestamp(START + HOUR);
    let later = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 13_000),
    );
    assert_eq!(s.registry.record(&record_id).flagged_by, later);

    e.ledger().set_timestamp(START + DAY);
    assert_eq!(
        s.access_manager
            .try_execute(target, &resolve_flag, &accept_reviewed, &council)
            .err(),
        Some(Ok(err(SecurityRegistryError::FlagChanged)))
    );
    let record = s.registry.record(&record_id);
    assert_eq!(record.flagged_by, later);
    assert_eq!(record.reference_quantity, 1_000 * UNIT);
    assert_eq!(s.registry.collateral_value(&loan_id), 8_000_000 * UNIT);

    assert_eq!(s.access_manager.get_schedule(&operation_id), START + DAY);
    s.access_manager
        .cancel(target, &resolve_flag, &accept_reviewed, &council, &council);
    let escalate_later = decision(e, record_id, later, FlagOutcome::Escalated);
    s.access_manager
        .schedule(target, &resolve_flag, &escalate_later, &0, &council);
    e.ledger().set_timestamp(START + 2 * DAY);
    s.access_manager
        .execute(target, &resolve_flag, &escalate_later, &council);
    assert!(emitted(
        &s,
        flag_resolved(e, loan_id, record_id, later, FlagOutcome::Escalated)
    ));
}

/// A decision on an inspection that lost the flag can never run, even left
/// scheduled: once the new flag is settled it fails with `NotFlagged`, the
/// flag can't return to an inspection approved once, and the operation
/// expires a week after it became ready.
#[test]
fn a_decision_on_an_inspection_that_lost_the_flag_never_runs() {
    let s = setup();
    let e = &s.env;
    let council = council_member(&s);
    let target = &s.registry.address;
    let resolve_flag = Symbol::new(e, "resolve_flag");

    let loan_id = loan_with_terms(&s);
    let (record_id, reviewed) = flagged_record(&s, loan_id, 9_200);
    let accept_reviewed = decision(e, record_id, reviewed, FlagOutcome::Accepted);
    let (operation_id, _) =
        s.access_manager
            .schedule(target, &resolve_flag, &accept_reviewed, &0, &council);

    // 1,300 t takes the flag over, and the council requires a top-up on it.
    e.ledger().set_timestamp(START + HOUR);
    let later = inspect(
        &s,
        record_id,
        &certificate(&s, InspectionKind::StockCount, 13_000),
    );
    let top_up_later = decision(e, record_id, later, FlagOutcome::TopUpRequired);
    s.access_manager
        .schedule(target, &resolve_flag, &top_up_later, &0, &council);
    e.ledger().set_timestamp(START + HOUR + DAY);
    s.access_manager
        .execute(target, &resolve_flag, &top_up_later, &council);
    assert_eq!(s.registry.record(&record_id).flagged_by, 0);

    assert_eq!(
        s.access_manager
            .try_execute(target, &resolve_flag, &accept_reviewed, &council)
            .err(),
        Some(Ok(err(SecurityRegistryError::NotFlagged)))
    );
    assert_eq!(
        s.registry
            .try_approve_inspection(&s.second_operator, &reviewed),
        Err(Ok(err(SecurityRegistryError::AlreadyApproved)))
    );
    assert_eq!(
        s.registry.record(&record_id).reference_quantity,
        1_000 * UNIT
    );
    let ready = START + DAY;
    assert_eq!(s.access_manager.get_schedule(&operation_id), ready);
    // The access-manager's `EXPIRATION`: a week after it became ready.
    e.ledger().set_timestamp(ready + 7 * DAY);
    assert_eq!(s.access_manager.get_schedule(&operation_id), 0);
}

#[test]
fn a_flag_can_be_resolved_until_the_record_closes() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (released, _) = flagged_record(&s, loan_id, 9_000);
    s.registry.release_with_consent(&released, &h(e, 20));

    // A count entered before enforcement started flags the record under
    // enforcement, which is still open: the flag can be resolved there.
    let enforced = active(&s, loan_id, &bl(e, 10_000));
    let count = enter(
        &s,
        enforced,
        &certificate(&s, InspectionKind::StockCount, 9_000),
    );
    set_default(&s, loan_id);
    s.registry.start_enforcement(&s.agent, &enforced);
    approve(&s, count);
    assert_eq!(s.registry.record(&enforced).flagged_by, count);
    s.registry
        .resolve_flag(&enforced, &count, &FlagOutcome::Escalated, &h(e, 19));
    mark_enforced(&s, enforced);

    for record_id in [released, enforced] {
        let flagged_by = s.registry.record(&record_id).flagged_by;
        assert_ne!(flagged_by, 0);
        assert_eq!(
            s.registry
                .try_resolve_flag(&record_id, &flagged_by, &FlagOutcome::Accepted, &h(e, 19)),
            Err(Ok(err(SecurityRegistryError::WrongRecordStatus)))
        );
    }
}

#[test]
fn resolve_flag_needs_the_owner_and_an_existing_record() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let (record_id, count) = flagged_record(&s, loan_id, 9_000);
    assert_eq!(
        s.registry
            .try_resolve_flag(&99, &count, &FlagOutcome::Accepted, &h(e, 19)),
        Err(Ok(err(SecurityRegistryError::NonExistentRecord)))
    );
    s.env.mock_auths(&[]);
    assert!(s
        .registry
        .try_resolve_flag(&record_id, &count, &FlagOutcome::Accepted, &h(e, 19))
        .is_err());
}

// ################## PANEL / CONSENTS ##################

#[test]
fn the_inspector_panel_applies_to_new_entries() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = register(&s, loan_id, 0, &bl(e, 10));
    assert_eq!(s.registry.inspectors(), vec![e, s.inspector.clone()]);
    let input = certificate(&s, InspectionKind::StockCount, 10);
    let entered = enter(&s, record_id, &input);

    let replacement = Address::generate(e);
    let panel = vec![e, replacement.clone()];
    s.registry.set_inspectors(&panel);
    assert!(emitted(
        &s,
        event::InspectorsSet {
            inspectors: panel.clone(),
        }
    ));
    assert_eq!(s.registry.inspectors(), panel);

    assert_eq!(
        s.registry
            .try_record_inspection(&s.operator, &record_id, &input),
        Err(Ok(err(SecurityRegistryError::NotInspector)))
    );
    enter(
        &s,
        record_id,
        &NewInspection {
            inspector: replacement,
            ..input
        },
    );
    // What was entered before the change can still be approved.
    approve(&s, entered);

    s.env.mock_auths(&[]);
    assert!(s.registry.try_set_inspectors(&panel).is_err());
}

#[test]
fn extension_consents_are_kept_per_loan() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let other_loan = loan_with_terms(&s);
    assert_eq!(s.registry.extension_consents(&loan_id).len(), 0);

    let new_maturity = START + 120 * DAY;
    s.registry
        .record_extension_consent(&loan_id, &new_maturity, &h(e, 18));
    assert!(emitted(
        &s,
        event::ExtensionConsent {
            loan_id,
            new_maturity,
            consent_hash: h(e, 18),
        }
    ));
    s.registry
        .record_extension_consent(&loan_id, &(START + 150 * DAY), &h(e, 20));
    assert_eq!(
        s.registry.extension_consents(&loan_id),
        vec![e, h(e, 18), h(e, 20)]
    );
    assert_eq!(s.registry.extension_consents(&other_loan).len(), 0);

    // The consent changes nothing on the loan: `amend_economics` does.
    assert_eq!(s.loan_registry.outstanding(&loan_id), SENIOR,);

    assert!(s
        .registry
        .try_record_extension_consent(&99, &new_maturity, &h(e, 18))
        .is_err());
    let closed = draw_loan(&s, false);
    loan_call(
        &s,
        "close_loan",
        vec![
            e,
            closed.into_val(e),
            loan_registry::ClosureReason::Cancelled.into_val(e),
        ],
    );
    assert_eq!(
        s.registry
            .try_record_extension_consent(&closed, &new_maturity, &h(e, 18)),
        Err(Ok(err(SecurityRegistryError::LoanClosed)))
    );

    s.env.mock_auths(&[]);
    assert!(s
        .registry
        .try_record_extension_consent(&loan_id, &new_maturity, &h(e, 18))
        .is_err());
}

// ################## coverage_detail ##################

#[test]
fn coverage_detail_shows_what_stands_behind_the_value() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, true);
    assert_eq!(
        s.registry.try_coverage_detail(&loan_id),
        Err(Ok(err(SecurityRegistryError::NoTerms)))
    );
    s.registry.set_terms(&loan_id, &copper_terms());
    assert_eq!(margin_call_at(&s, loan_id), START);

    let goods = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, goods, 8_000);
    let cash = active(
        &s,
        loan_id,
        &usd_record(e, Protection::CashCover, 1_000_000),
    );
    // Insurance and pending records stay out of it.
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::InsuranceLossPayee, 10_000_000),
    );
    register(&s, loan_id, 0, &bl(e, 10));

    let debt = 6_000_000 * UNIT as u128;
    assert_eq!(
        s.registry.coverage_detail(&loan_id),
        CoverageDetail {
            value: 9_000_000 * UNIT,
            stale_value: 0,
            flagged_value: 0,
            debt,
            coverage_bps: 15_000,
            ltv_bps: 6_667,
            margin_call_at: 0,
            cure_by: 0,
            price_stale: false,
            records: vec![
                e,
                CountedRecord {
                    record_id: goods,
                    counted_quantity: 1_000 * UNIT,
                    value_per_unit: 8_000 * UNIT,
                    mark_at: START,
                    stale: false,
                    flagged: false,
                },
                CountedRecord {
                    record_id: cash,
                    counted_quantity: 1_000_000 * UNIT,
                    value_per_unit: PAR_VALUE,
                    mark_at: START,
                    stale: false,
                    flagged: false,
                },
            ],
        }
    );
    assert_eq!(
        s.registry.coverage_detail(&loan_id).coverage_bps,
        s.registry.coverage(&loan_id)
    );

    // A flagged record counts at what was found, in `value` and apart.
    let count = inspect(
        &s,
        goods,
        &certificate(&s, InspectionKind::StockCount, 9_000),
    );
    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(s.registry.record(&goods).flagged_by, count);
    assert_eq!(detail.value, 8_200_000 * UNIT);
    assert_eq!(detail.flagged_value, 7_200_000 * UNIT);
    assert_eq!(detail.stale_value, 0);
    let first = detail.records.get(0).unwrap();
    assert_eq!(first.counted_quantity, 900 * UNIT);
    assert!(first.flagged);
}

#[test]
fn coverage_detail_shows_an_open_margin_call_and_a_stale_price() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);

    // No security yet: the call opened with the terms, 7 days to cure.
    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(detail.margin_call_at, START);
    assert_eq!(detail.cure_by, START + 7 * DAY);
    assert_eq!(detail.ltv_bps, u32::MAX);
    assert_eq!(detail.value, 0);
    assert_eq!(detail.records.len(), 0);

    // A goods record without a mark: counted, worth nothing, price stale.
    let goods = active(&s, loan_id, &bl(e, 10_000));
    let detail = s.registry.coverage_detail(&loan_id);
    assert!(detail.price_stale);
    assert_eq!(detail.value, 0);
    let record = detail.records.get(0).unwrap();
    assert_eq!(record.record_id, goods);
    assert_eq!(record.counted_quantity, 1_000 * UNIT);
    assert_eq!(record.value_per_unit, 0);
    assert_eq!(record.mark_at, 0);

    // Marked, it cures; two days later the price is still fresh, then not.
    revalue(&s, goods, 10_000);
    let detail = s.registry.coverage_detail(&loan_id);
    assert!(!detail.price_stale);
    assert_eq!((detail.margin_call_at, detail.cure_by), (0, 0));
    e.ledger().set_timestamp(START + 2 * DAY);
    assert!(!s.registry.coverage_detail(&loan_id).price_stale);
    e.ledger().set_timestamp(START + 2 * DAY + 1);
    assert!(s.registry.coverage_detail(&loan_id).price_stale);
}

#[test]
fn coverage_detail_without_debt_has_max_coverage_and_no_ltv() {
    let s = setup();
    let e = &s.env;
    let loan_id = draw_loan(&s, false);
    s.registry.set_terms(&loan_id, &copper_terms());
    active(&s, loan_id, &usd_record(e, Protection::CashCover, 1_000));
    let detail = s.registry.coverage_detail(&loan_id);
    assert_eq!(detail.debt, 0);
    assert_eq!(detail.coverage_bps, u32::MAX);
    assert_eq!(detail.ltv_bps, 0);
    assert_eq!(detail.value, 1_000 * UNIT);
}

#[test]
fn records_go_stale_without_attestation_or_inspection() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let bl_id = active(&s, loan_id, &bl(e, 5_000));
    revalue(&s, bl_id, 10_000);
    let warehouse = active(
        &s,
        loan_id,
        &goods_record(e, Protection::WarehousePledge, 5_000),
    );
    revalue(&s, warehouse, 10_000);
    let cash = active(&s, loan_id, &usd_record(e, Protection::CashCover, 1_000));
    let attest_all = || {
        for record_id in [bl_id, warehouse, cash] {
            s.registry.attest(&s.agent, &record_id);
        }
    };
    let stale_value = || s.registry.coverage_detail(&loan_id).stale_value;
    let total = 10_001_000 * UNIT;

    // At the limit a confirmation is still good; past it every record is stale.
    e.ledger().set_timestamp(START + 7 * DAY);
    assert_eq!(stale_value(), 0);
    e.ledger().set_timestamp(START + 7 * DAY + 1);
    assert_eq!(stale_value(), total);
    assert_eq!(s.registry.coverage_detail(&loan_id).value, total);

    // Confirmed again; 30 days from perfection only the warehouse needs a count.
    attest_all();
    assert_eq!(stale_value(), 0);
    e.ledger().set_timestamp(START + 14 * DAY);
    attest_all();
    e.ledger().set_timestamp(START + 21 * DAY);
    attest_all();
    e.ledger().set_timestamp(START + 28 * DAY);
    attest_all();
    e.ledger().set_timestamp(START + 30 * DAY);
    assert_eq!(stale_value(), 0);
    e.ledger().set_timestamp(START + 30 * DAY + 1);
    assert_eq!(stale_value(), 5_000_000 * UNIT);
    let records = s.registry.coverage_detail(&loan_id).records;
    assert!(!records.get(0).unwrap().stale);
    assert!(records.get(1).unwrap().stale);
    assert!(!records.get(2).unwrap().stale);

    // A count dated today resets it. The date counts, not the entry.
    let count = certificate(&s, InspectionKind::StockCount, 5_000);
    let inspection_id = enter(&s, warehouse, &count);
    assert_eq!(stale_value(), 5_000_000 * UNIT);
    approve(&s, inspection_id);
    assert_eq!(stale_value(), 0);

    // An assay is no count.
    attest_all();
    e.ledger().set_timestamp(START + 61 * DAY + 2);
    attest_all();
    assert_eq!(stale_value(), 5_000_000 * UNIT);
    inspect(
        &s,
        warehouse,
        &NewInspection {
            grade: 999_900_000,
            ..certificate(&s, InspectionKind::SamplingAssay, 0)
        },
    );
    assert_eq!(stale_value(), 5_000_000 * UNIT);

    // An interval of 0 is off.
    s.registry.set_terms(
        &loan_id,
        &Terms {
            attestation_interval: 0,
            inspection_interval: 0,
            ..copper_terms()
        },
    );
    e.ledger().set_timestamp(START + 1_000 * DAY);
    assert_eq!(stale_value(), 0);
}

#[test]
fn inspection_writes_stop_while_paused() {
    let s = setup();
    let e = &s.env;
    let loan_id = loan_with_terms(&s);
    let record_id = active(&s, loan_id, &bl(e, 10_000));
    revalue(&s, record_id, 8_000);
    let input = certificate(&s, InspectionKind::StockCount, 9_000);
    let inspection_id = enter(&s, record_id, &input);
    let flagged = inspect(&s, record_id, &input);
    assert_eq!(s.registry.record(&record_id).flagged_by, flagged);

    s.registry.pause(&s.admin);
    let paused = Some(Ok(PausableError::EnforcedPause.into()));
    assert_eq!(
        s.registry
            .try_record_inspection(&s.operator, &record_id, &input)
            .err(),
        paused
    );
    assert_eq!(
        s.registry
            .try_approve_inspection(&s.second_operator, &inspection_id)
            .err(),
        paused
    );
    assert_eq!(
        s.registry
            .try_resolve_flag(&record_id, &flagged, &FlagOutcome::Escalated, &h(e, 19))
            .err(),
        paused
    );
    assert_eq!(
        s.registry
            .try_set_inspectors(&vec![e, s.inspector.clone()])
            .err(),
        paused
    );
    assert_eq!(
        s.registry
            .try_record_extension_consent(&loan_id, &START, &h(e, 18))
            .err(),
        paused
    );
    // Reads go on.
    assert_eq!(s.registry.inspections(&record_id).len(), 2);
    assert_eq!(s.registry.coverage_detail(&loan_id).value, 7_200_000 * UNIT);
}
