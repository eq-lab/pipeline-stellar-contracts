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
    access_manager: AccessManagerClient<'a>,
    loan_registry: LoanRegistryClient<'a>,
    registry: SecurityRegistryClient<'a>,
}

const AGENT_FUNCTIONS: [&str; 9] = [
    "register",
    "perfect",
    "handover",
    "attest",
    "add_doc",
    "release",
    "report_mandate_breach",
    "start_enforcement",
    "mark_enforced",
];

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

    Setup {
        loan_registry: LoanRegistryClient::new(e, &loan_registry_addr),
        registry: SecurityRegistryClient::new(e, &registry_addr),
        env,
        admin,
        agent,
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

/// The doc's loan 42: $6,000,000 senior for 90 days at 12 % a year,
/// disbursed when `disburse` is true.
fn draw_loan(s: &Setup, disburse: bool) -> u32 {
    let e = &s.env;
    let senior = SENIOR;
    let economics = ImmutableLoanData {
        borrower_ref: BytesN::from_array(e, &[1u8; 32]),
        original_facility_size: 10_000_000 * UNIT as u128,
        original_senior_tranche: senior,
        original_equity_tranche: 4_000_000 * UNIT as u128,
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
    let loan_id = u32::try_from_val(e, &ret).unwrap();
    if disburse {
        s.loan_registry.disburse(&loan_id, &senior);
    }
    loan_id
}

fn copper_terms() -> Terms {
    Terms {
        advance_ratio_bps: 8_000,
        margin_call_ratio_bps: 8_500,
        cure_period: 7 * DAY,
        price_stale_after: 2 * DAY,
        payment_term: PaymentTerm::OpenAccount,
        grace_period: 10 * DAY,
        default_rate: 180_000,
        attestation_interval: 7 * DAY,
        inspection_interval: 30 * DAY,
        tolerance_bps: 50,
        grade_tolerance_bps: 100,
        margin_call_at: 0,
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

/// Repays the loan's principal and interest in full, as the minter would.
fn repay_all(s: &Setup, loan_id: u32) {
    let principal = s.loan_registry.outstanding(&loan_id);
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

/// `debt / value` in bps, rounded up, with the loan registry's debt now.
fn expected_ltv(s: &Setup, loan_id: u32, value: i128) -> u32 {
    let money = s.loan_registry.loan_money(&loan_id);
    ((money.outstanding + money.accrued_interest) * 10_000).div_ceil(value as u128) as u32
}

fn margin_call_at(s: &Setup, loan_id: u32) -> u64 {
    s.registry.terms(&loan_id).margin_call_at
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
    s.registry.pause(&s.admin);
    assert_eq!(
        s.registry.try_register(&s.agent, &loan_id, &0, &bl(e, 10)),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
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
    s.registry.check_coverage(&loan_id);
    assert_eq!(margin_call_at(&s, loan_id), 0);
    assert_eq!(s.registry.mark_age(&loan_id), 3 * DAY);

    // A price_stale_after of 0 sets no age limit: the call opens.
    s.registry.set_terms(
        &loan_id,
        &Terms {
            price_stale_after: 0,
            ..copper_terms()
        },
    );
    assert_eq!(margin_call_at(&s, loan_id), day_3);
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
fn set_terms_keeps_the_contracts_margin_call() {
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
            ..copper_terms()
        },
    );
    // No security: the call opens now, not at 123.
    assert_eq!(margin_call_at(&s, loan_id), START);

    e.ledger().set_timestamp(START + DAY);
    s.registry.set_terms(&loan_id, &copper_terms());
    assert_eq!(margin_call_at(&s, loan_id), START);

    // A prepayment of $8,000,000 counts at face: 75 %, cured.
    active(
        &s,
        loan_id,
        &usd_record(e, Protection::Prepayment, 8_000_000),
    );
    assert_eq!(margin_call_at(&s, loan_id), 0);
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
    // Equal ratios are allowed.
    s.registry.set_terms(
        &loan_id,
        &Terms {
            margin_call_ratio_bps: 8_000,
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

    // The instance is loaded on every call: per-record keys would grow it
    // without bound.
    e.as_contract(&s.registry.address, || {
        for key in [
            storage::DataKey::Record(record_id),
            storage::DataKey::SecurityLot(lot_id),
            storage::DataKey::OpenRecords(loan_id),
            storage::DataKey::LoanTerms(loan_id),
        ] {
            assert!(!e.storage().instance().has(&key));
            assert!(e.storage().persistent().has(&key));
        }
    });
}
