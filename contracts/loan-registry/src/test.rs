#![cfg(test)]
use access_manager::{AccessManager, AccessManagerClient, AccessManagerError};
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Ledger as _},
    vec, Address, Env, IntoVal, String, Symbol, TryFromVal, Val, Vec,
};
use stellar_contract_utils::pausable::PausableError;

use super::*;

const NAME: &str = "Pipeline Loan Registry";
const SYMBOL: &str = "PLLR";

const SERVICER_ROLE: Symbol = symbol_short!("servicer");

const DEFAULT_SENIOR_TRANCHE: u128 = 1_000_000_000;
const DEFAULT_EQUITY_TRANCHE: u128 = 200_000_000;
const DEFAULT_FACILITY: u128 = 1_200_000_000;
const DEFAULT_RATE: u32 = ONE as u32 / 10;
const DEFAULT_CCR: u32 = ONE as u32;
const DEFAULT_METADATA_URI: &str = "metadata uri";

struct Setup<'a> {
    env: Env,
    servicer: Address,
    access_manager: AccessManagerClient<'a>,
    registry: LoanRegistryClient<'a>,
}

fn register<'a>(e: &Env, owner: &Address) -> LoanRegistryClient<'a> {
    let addr = e.register(
        LoanRegistry,
        (
            owner.clone(),
            String::from_str(e, NAME),
            String::from_str(e, SYMBOL),
        ),
    );
    LoanRegistryClient::new(e, &addr)
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let servicer = Address::generate(&env);

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);
    let registry = register(&env, &access_manager_addr);

    access_manager.set_target_function_role(
        &registry.address,
        &vec![
            &env,
            Symbol::new(&env, "draw_loan"),
            Symbol::new(&env, "update_mutable"),
            Symbol::new(&env, "record_payment"),
            Symbol::new(&env, "rollover"),
            Symbol::new(&env, "amend_economics"),
            Symbol::new(&env, "set_default"),
            Symbol::new(&env, "close_loan"),
            Symbol::new(&env, "pause"),
            Symbol::new(&env, "unpause"),
        ],
        &SERVICER_ROLE,
        &admin,
    );
    access_manager.grant_role(&SERVICER_ROLE, &servicer, &0, &admin);

    let yield_minter = Address::generate(&env);
    access_manager.execute(
        &registry.address,
        &Symbol::new(&env, "set_yield_minter"),
        &vec![&env, yield_minter.into_val(&env)],
        &admin,
    );

    Setup {
        env,
        servicer,
        access_manager,
        registry,
    }
}

fn exec_via_access_manager(s: &Setup, caller: &Address, func: &str, args: Vec<Val>) -> Val {
    s.access_manager.execute(
        &s.registry.address,
        &Symbol::new(&s.env, func),
        &args,
        caller,
    )
}

fn default_economics() -> ImmutableLoanData {
    ImmutableLoanData {
        original_facility_size: DEFAULT_FACILITY,
        original_senior_tranche: DEFAULT_SENIOR_TRANCHE,
        original_equity_tranche: DEFAULT_EQUITY_TRANCHE,
        original_offtaker_price: DEFAULT_FACILITY,
        senior_interest_rate: DEFAULT_RATE,
        origination_date: 0,
        original_maturity_date: YEAR as u64,
    }
}

fn default_location(e: &Env) -> LocationUpdate {
    LocationUpdate {
        location_type: LocationType::Vessel,
        location_identifier: String::from_str(e, "location"),
        tracking_url: String::from_str(e, "tracking url"),
        updated_at: 0,
    }
}

fn draw_default_loan(s: &Setup, to: &Address) -> u32 {
    let e = &s.env;
    let ret = exec_via_access_manager(
        s,
        &s.servicer,
        "draw_loan",
        vec![
            e,
            to.into_val(e),
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            default_economics().into_val(e),
            DEFAULT_CCR.into_val(e),
            default_location(e).into_val(e),
        ],
    );
    u32::try_from_val(e, &ret).unwrap()
}

#[test]
fn init_sets_metadata_and_manager_ownership() {
    let s = setup();
    assert_eq!(s.registry.name(), String::from_str(&s.env, NAME));
    assert_eq!(s.registry.symbol(), String::from_str(&s.env, SYMBOL));
    assert_eq!(
        s.registry.get_owner(),
        Some(s.access_manager.address.clone())
    );
    assert_eq!(s.registry.next_loan_id(), 0);
}

#[test]
fn draw_loan_mints_and_records_state() {
    let s = setup();
    let borrower = Address::generate(&s.env);

    let loan_id = draw_default_loan(&s, &borrower);

    assert_eq!(loan_id, 0);
    assert_eq!(s.registry.next_loan_id(), 1);
    assert_eq!(s.registry.owner_of(&loan_id), borrower);
    assert_eq!(s.registry.balance(&borrower), 1);
    assert_eq!(
        s.registry.token_uri(&loan_id),
        String::from_str(&s.env, DEFAULT_METADATA_URI)
    );

    let immutable = s.registry.immutable_loan_data(&loan_id);
    assert_eq!(immutable.original_senior_tranche, DEFAULT_SENIOR_TRANCHE);

    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Performing);
    assert_eq!(mutable.current_maturity_timestamp, YEAR as u64);
    assert_eq!(mutable.next_economics_epochs_id, 1);
}

#[test]
fn draw_loan_rejects_low_ccr() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    assert_eq!(
        s.registry.try_draw_loan(
            &borrower,
            &String::from_str(&s.env, DEFAULT_METADATA_URI),
            &default_economics(),
            &(DEFAULT_CCR - 1),
            &default_location(&s.env),
        ),
        Err(Ok(LoanRegistryError::LowCcr.into()))
    );
}

#[test]
fn draw_loan_rejects_mismatched_tranches() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let mut bad = default_economics();
    bad.original_equity_tranche += 1;
    assert_eq!(
        s.registry.try_draw_loan(
            &borrower,
            &String::from_str(&s.env, DEFAULT_METADATA_URI),
            &bad,
            &DEFAULT_CCR,
            &default_location(&s.env),
        ),
        Err(Ok(LoanRegistryError::InvalidTranches.into()))
    );
}

#[test]
fn draw_loan_rejects_future_origination_date() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let mut bad = default_economics();
    bad.origination_date = 1;
    assert_eq!(
        s.registry.try_draw_loan(
            &borrower,
            &String::from_str(&s.env, DEFAULT_METADATA_URI),
            &bad,
            &DEFAULT_CCR,
            &default_location(&s.env),
        ),
        Err(Ok(LoanRegistryError::InvalidOriginationDate.into()))
    );
}

#[test]
fn caller_without_role_cannot_draw() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    let borrower = Address::generate(&s.env);
    let e = &s.env;
    assert_eq!(
        s.access_manager
            .try_execute(
                &s.registry.address,
                &Symbol::new(e, "draw_loan"),
                &vec![
                    e,
                    borrower.into_val(e),
                    String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
                    default_economics().into_val(e),
                    DEFAULT_CCR.into_val(e),
                    default_location(e).into_val(e),
                ],
                &stranger,
            )
            .err(),
        Some(Ok(AccessManagerError::Unauthorized.into()))
    );
}

#[test]
fn transfer_is_blocked() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let other = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    assert_eq!(
        s.registry.try_transfer(&borrower, &other, &loan_id),
        Err(Ok(LoanRegistryError::NonTransferable.into()))
    );
}

#[test]
fn approve_is_blocked() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let spender = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    assert_eq!(
        s.registry.try_approve(&borrower, &spender, &loan_id, &1000),
        Err(Ok(LoanRegistryError::NonTransferable.into()))
    );
}

#[test]
fn update_mutable_changes_status_and_ccr() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "update_mutable",
        vec![
            e,
            loan_id.into_val(e),
            String::from_str(e, "new metadata uri").into_val(e),
            LoanStatus::WatchList.into_val(e),
            2_000_000u32.into_val(e),
            default_location(e).into_val(e),
        ],
    );

    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::WatchList);
    assert_eq!(mutable.ccr, 2_000_000);
    assert_eq!(
        s.registry.token_uri(&loan_id),
        String::from_str(e, "new metadata uri")
    );
}

#[test]
fn interest_accrues_and_payment_is_recorded() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);

    s.env.ledger().set_timestamp(YEAR as u64);
    let expected_interest = u128::from(DEFAULT_RATE) * DEFAULT_SENIOR_TRANCHE / ONE;
    assert_eq!(s.registry.max_interest(&loan_id), expected_interest);
    assert_eq!(expected_interest, 100_000_000);

    let repayment = RepaymentData {
        offtaker_received: 60_000_000,
        senior_principal_repaid: 10_000_000,
        senior_interest: 50_000_000,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    let e = &s.env;
    let ret = exec_via_access_manager(
        &s,
        &s.servicer,
        "record_payment",
        vec![e, loan_id.into_val(e), repayment.clone().into_val(e)],
    );
    let repayment_id = u32::try_from_val(e, &ret).unwrap();
    assert_eq!(repayment_id, 0);

    let cumulative = s.registry.cumulative_repayment_data(&loan_id);
    assert_eq!(cumulative.senior_interest, 50_000_000);
    assert_eq!(cumulative.senior_principal_repaid, 10_000_000);
    assert_eq!(
        s.registry.repayment_data(&loan_id, &repayment_id),
        repayment
    );
    assert_eq!(
        s.registry
            .mutable_loan_data(&loan_id)
            .next_economics_epochs_id,
        2
    );
}

#[test]
fn record_payment_rejects_overallocation() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let bad = RepaymentData {
        offtaker_received: 100,
        senior_principal_repaid: 200,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::WrongRepaymentData.into()))
    );
}

#[test]
fn record_payment_rejects_offtaker_ceiling_breach_single_call() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let bad = RepaymentData {
        offtaker_received: DEFAULT_FACILITY + 1,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: DEFAULT_FACILITY + 1,
    };
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::OfftakerExceedsPrice.into()))
    );
}

#[test]
fn record_payment_accepts_offtaker_amount_exactly_at_ceiling() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let repayment = RepaymentData {
        offtaker_received: DEFAULT_FACILITY,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: DEFAULT_FACILITY,
    };
    s.registry.record_payment(&loan_id, &repayment);
    assert_eq!(
        s.registry
            .cumulative_repayment_data(&loan_id)
            .offtaker_received,
        DEFAULT_FACILITY
    );
}

#[test]
fn record_payment_rejects_offtaker_ceiling_breach_across_calls() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);

    // Individually valid (700M < 1.2B facility) on its own, but two of them
    // push the cumulative total past the offtaker ceiling — the exact shape
    // of the staging incident.
    let half = DEFAULT_FACILITY * 7 / 12;
    let repayment = RepaymentData {
        offtaker_received: half,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: half,
    };
    s.registry.record_payment(&loan_id, &repayment);

    assert_eq!(
        s.registry.try_record_payment(&loan_id, &repayment),
        Err(Ok(LoanRegistryError::OfftakerExceedsPrice.into()))
    );
}

#[test]
fn record_payment_rejects_principal_ceiling_breach_single_call() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let bad = RepaymentData {
        offtaker_received: DEFAULT_SENIOR_TRANCHE + 1,
        senior_principal_repaid: DEFAULT_SENIOR_TRANCHE + 1,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::PrincipalExceedsTranche.into()))
    );
}

#[test]
fn record_payment_accepts_principal_amount_exactly_at_ceiling() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let repayment = RepaymentData {
        offtaker_received: DEFAULT_SENIOR_TRANCHE,
        senior_principal_repaid: DEFAULT_SENIOR_TRANCHE,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    s.registry.record_payment(&loan_id, &repayment);
    assert_eq!(
        s.registry
            .cumulative_repayment_data(&loan_id)
            .senior_principal_repaid,
        DEFAULT_SENIOR_TRANCHE
    );
}

#[test]
fn record_payment_rejects_principal_ceiling_breach_across_calls() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);

    // Individually valid (below the tranche) on its own, but two of them push
    // the cumulative principal past the original senior tranche.
    let half = DEFAULT_SENIOR_TRANCHE * 7 / 12;
    let repayment = RepaymentData {
        offtaker_received: half,
        senior_principal_repaid: half,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    s.registry.record_payment(&loan_id, &repayment);

    assert_eq!(
        s.registry.try_record_payment(&loan_id, &repayment),
        Err(Ok(LoanRegistryError::PrincipalExceedsTranche.into()))
    );
}

#[test]
fn default_then_close_lifecycle() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "set_default",
        vec![e, loan_id.into_val(e), 500_000u32.into_val(e)],
    );
    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Default);
    assert_eq!(mutable.ccr, 500_000);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_loan",
        vec![e, loan_id.into_val(e), ClosureReason::Default.into_val(e)],
    );
    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Closed);
    assert_eq!(mutable.closure_reason, ClosureReason::Default);
}

#[test]
fn defaulted_loan_cannot_close_with_non_default_reason() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "set_default",
        vec![e, loan_id.into_val(e), 500_000u32.into_val(e)],
    );
    assert_eq!(
        s.registry
            .try_close_loan(&loan_id, &ClosureReason::EarlyRepayment),
        Err(Ok(LoanRegistryError::WrongCurrentStatus.into()))
    );
}

#[test]
fn rollover_before_maturity_is_rejected() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    assert_eq!(
        s.registry
            .try_rollover(&loan_id, &DEFAULT_RATE, &(2 * YEAR as u64)),
        Err(Ok(LoanRegistryError::NotMatured.into()))
    );
}

#[test]
fn rollover_after_maturity_reopens_loan() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    let e = &s.env;

    s.env.ledger().set_timestamp(YEAR as u64 + 1);
    let new_maturity = 2 * YEAR as u64;
    exec_via_access_manager(
        &s,
        &s.servicer,
        "rollover",
        vec![
            e,
            loan_id.into_val(e),
            120_000u32.into_val(e),
            new_maturity.into_val(e),
        ],
    );

    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Performing);
    assert_eq!(mutable.current_maturity_timestamp, new_maturity);
    assert_eq!(mutable.next_economics_epochs_id, 2);
}

fn record_zero_payment(s: &Setup, loan_id: u32) {
    let e = &s.env;
    let repayment = RepaymentData {
        offtaker_received: 10,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 10,
    };
    exec_via_access_manager(
        s,
        &s.servicer,
        "record_payment",
        vec![e, loan_id.into_val(e), repayment.into_val(e)],
    );
}

#[test]
fn consume_yield_returns_repayment_and_guards_against_double_mint() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    record_zero_payment(&s, loan_id);

    assert!(s.registry.can_yield_be_minted(&loan_id, &0));

    let repayment = s.registry.consume_yield(&loan_id, &0);
    assert_eq!(repayment.offtaker_received, 10);

    assert!(!s.registry.can_yield_be_minted(&loan_id, &0));
}

#[test]
fn consume_yield_twice_is_rejected() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    record_zero_payment(&s, loan_id);

    s.registry.consume_yield(&loan_id, &0);
    assert_eq!(
        s.registry.try_consume_yield(&loan_id, &0),
        Err(Ok(LoanRegistryError::AlreadyMinted.into()))
    );
}

#[test]
fn consume_yield_rejects_non_yield_minter() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s, &borrower);
    record_zero_payment(&s, loan_id);

    s.env.mock_auths(&[]);
    assert!(s.registry.try_consume_yield(&loan_id, &0).is_err());
}

#[test]
fn paused_registry_rejects_draw() {
    let s = setup();
    let borrower = Address::generate(&s.env);
    let e = &s.env;

    exec_via_access_manager(&s, &s.servicer, "pause", vec![e, s.servicer.into_val(e)]);
    assert!(s.registry.paused());

    assert_eq!(
        s.registry.try_draw_loan(
            &borrower,
            &String::from_str(e, DEFAULT_METADATA_URI),
            &default_economics(),
            &DEFAULT_CCR,
            &default_location(e),
        ),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
}
