#![cfg(test)]
use access_manager::{AccessManager, AccessManagerClient, AccessManagerError};
use soroban_sdk::{
    contract, contractimpl, symbol_short,
    testutils::{Address as _, Ledger as _},
    vec, Address, BytesN, Env, IntoVal, String, Symbol, TryFromVal, Val, Vec,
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
const DEFAULT_METADATA_URI: &str = "metadata uri";
const DEFAULT_MAX_FEE_BPS: u32 = 2_000;
const DEFAULT_MAX_RESIDUAL: u128 = 1_000;

// ################## MOCK sPLUSD / POCKET ##################

// Both mocks cover all but a configured `shortfall` of each request, and
// count their calls.

fn covered(e: &Env, amount: i128) -> i128 {
    let shortfall: i128 = e
        .storage()
        .instance()
        .get(&symbol_short!("short"))
        .unwrap_or(0);
    let calls: u32 = e
        .storage()
        .instance()
        .get(&symbol_short!("calls"))
        .unwrap_or(0);
    e.storage()
        .instance()
        .set(&symbol_short!("calls"), &(calls + 1));
    amount - shortfall.min(amount)
}

#[contract]
struct MockStakedPlusd;

#[contractimpl]
impl MockStakedPlusd {
    pub fn __constructor(e: &Env, shortfall: i128) {
        e.storage()
            .instance()
            .set(&symbol_short!("short"), &shortfall);
    }

    pub fn carve_out(e: &Env, _caller: Address, _loan_id: u32, amount: i128) -> i128 {
        covered(e, amount)
    }

    pub fn calls(e: &Env) -> u32 {
        e.storage()
            .instance()
            .get(&symbol_short!("calls"))
            .unwrap_or(0)
    }
}

#[contract]
struct MockPocket;

#[contractimpl]
impl MockPocket {
    pub fn __constructor(e: &Env, shortfall: i128) {
        e.storage()
            .instance()
            .set(&symbol_short!("short"), &shortfall);
    }

    pub fn burn(e: &Env, _loan_id: u32, amount: i128) -> i128 {
        covered(e, amount)
    }
}

fn deploy_mock_staked_plusd(e: &Env, shortfall: i128) -> Address {
    e.register(MockStakedPlusd, (shortfall,))
}

fn deploy_mock_pocket(e: &Env, shortfall: i128) -> Address {
    e.register(MockPocket, (shortfall,))
}

struct Setup<'a> {
    env: Env,
    admin: Address,
    servicer: Address,
    minter: Address,
    capital_wallet: Address,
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
    let minter = Address::generate(&env);
    let capital_wallet = Address::generate(&env);

    let access_manager_addr = env.register(AccessManager, (admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &access_manager_addr);
    let registry = register(&env, &access_manager_addr);

    access_manager.set_target_function_role(
        &registry.address,
        &vec![
            &env,
            Symbol::new(&env, "draw_loan"),
            Symbol::new(&env, "update_mutable"),
            Symbol::new(&env, "rollover"),
            Symbol::new(&env, "amend_economics"),
            Symbol::new(&env, "set_default"),
            Symbol::new(&env, "write_down"),
            Symbol::new(&env, "adjust_interest"),
            Symbol::new(&env, "cure"),
            Symbol::new(&env, "close_loan"),
            Symbol::new(&env, "close_defaulted"),
            Symbol::new(&env, "pause"),
            Symbol::new(&env, "unpause"),
        ],
        &SERVICER_ROLE,
        &admin,
    );
    access_manager.grant_role(&SERVICER_ROLE, &servicer, &0, &admin);

    let e = &env;
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_minter"),
        &vec![e, minter.clone().into_val(e)],
        &admin,
    );
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_capital_wallet"),
        &vec![e, capital_wallet.clone().into_val(e)],
        &admin,
    );
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_max_fee_bps"),
        &vec![e, DEFAULT_MAX_FEE_BPS.into_val(e)],
        &admin,
    );
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_max_residual"),
        &vec![e, DEFAULT_MAX_RESIDUAL.into_val(e)],
        &admin,
    );
    let mock_staked_plusd = deploy_mock_staked_plusd(&env, 0);
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_staked_plusd"),
        &vec![e, mock_staked_plusd.into_val(e)],
        &admin,
    );
    let mock_pocket = deploy_mock_pocket(&env, 0);
    access_manager.execute(
        &registry.address,
        &Symbol::new(e, "set_pocket"),
        &vec![e, mock_pocket.into_val(e)],
        &admin,
    );

    Setup {
        env,
        admin,
        servicer,
        minter,
        capital_wallet,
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

fn default_borrower_ref(e: &Env) -> BytesN<32> {
    BytesN::from_array(e, &[7u8; 32])
}

fn default_economics(e: &Env) -> ImmutableLoanData {
    ImmutableLoanData {
        borrower_ref: default_borrower_ref(e),
        original_facility_size: DEFAULT_FACILITY,
        original_senior_tranche: DEFAULT_SENIOR_TRANCHE,
        original_equity_tranche: DEFAULT_EQUITY_TRANCHE,
        original_offtaker_price: DEFAULT_FACILITY,
        senior_interest_rate: DEFAULT_RATE,
        origination_date: 0,
        original_maturity_date: YEAR as u64,
    }
}

fn draw_default_loan(s: &Setup) -> u32 {
    let e = &s.env;
    let ret = exec_via_access_manager(
        s,
        &s.servicer,
        "draw_loan",
        vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            default_economics(e).into_val(e),
        ],
    );
    u32::try_from_val(e, &ret).unwrap()
}

fn disburse_full(s: &Setup, loan_id: u32) {
    s.registry.disburse(&loan_id, &DEFAULT_SENIOR_TRANCHE);
}

fn default_repayment() -> RepaymentData {
    RepaymentData {
        offtaker_received: 0,
        senior_principal_repaid: 0,
        senior_interest: 0,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    }
}

// ################## DRAW / METADATA ##################

#[test]
fn admin_config_views_reflect_setup() {
    let s = setup();
    assert_eq!(s.registry.minter(), s.minter.clone());
    assert_eq!(s.registry.capital_wallet(), s.capital_wallet.clone());
    assert_eq!(s.registry.max_fee_bps(), DEFAULT_MAX_FEE_BPS);
    assert_eq!(s.registry.max_residual(), DEFAULT_MAX_RESIDUAL);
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
fn draw_loan_mints_to_capital_wallet_as_approved() {
    let s = setup();
    let loan_id = draw_default_loan(&s);

    assert_eq!(loan_id, 0);
    assert_eq!(s.registry.next_loan_id(), 1);
    assert_eq!(s.registry.owner_of(&loan_id), s.capital_wallet);
    assert_eq!(
        s.registry.token_uri(&loan_id),
        String::from_str(&s.env, DEFAULT_METADATA_URI)
    );

    let immutable = s.registry.immutable_loan_data(&loan_id);
    assert_eq!(immutable.original_senior_tranche, DEFAULT_SENIOR_TRANCHE);
    assert_eq!(immutable.borrower_ref, default_borrower_ref(&s.env));

    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Approved);
    assert_eq!(mutable.next_economics_epochs_id, 0);
    assert_eq!(mutable.disbursed, 0);

    assert_eq!(s.registry.outstanding(&loan_id), 0);
    assert_eq!(s.registry.accrued_interest(&loan_id), 0);
}

#[test]
fn draw_loan_rejects_mismatched_tranches() {
    let s = setup();
    let e = &s.env;
    let mut bad = default_economics(e);
    bad.original_equity_tranche += 1;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            bad.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn draw_loan_rejects_invalid_maturity_date() {
    let s = setup();
    let e = &s.env;
    let mut bad = default_economics(e);
    bad.original_maturity_date = bad.origination_date;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            bad.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn draw_loan_rejects_offtaker_below_facility() {
    let s = setup();
    let e = &s.env;
    let mut bad = default_economics(e);
    bad.original_offtaker_price = bad.original_facility_size - 1;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            bad.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn caller_without_role_cannot_draw() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    let e = &s.env;
    assert_eq!(
        s.access_manager
            .try_execute(
                &s.registry.address,
                &Symbol::new(e, "draw_loan"),
                &vec![
                    e,
                    String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
                    default_economics(e).into_val(e),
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
    let other = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry.try_transfer(&s.capital_wallet, &other, &loan_id),
        Err(Ok(LoanRegistryError::NonTransferable.into()))
    );
}

#[test]
fn approve_is_blocked() {
    let s = setup();
    let spender = Address::generate(&s.env);
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry
            .try_approve(&s.capital_wallet, &spender, &loan_id, &1000),
        Err(Ok(LoanRegistryError::NonTransferable.into()))
    );
}

#[test]
fn paused_registry_rejects_draw() {
    let s = setup();
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "pause", vec![e, s.servicer.into_val(e)]);
    assert!(s.registry.paused());

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "draw_loan"),
        &vec![
            e,
            String::from_str(e, DEFAULT_METADATA_URI).into_val(e),
            default_economics(e).into_val(e),
        ],
        &s.servicer,
    );
    assert_eq!(result.err(), Some(Ok(PausableError::EnforcedPause.into())));
}

// ################## update_mutable ##################

#[test]
fn update_mutable_toggles_performing_and_watchlist() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "update_mutable",
        vec![
            e,
            loan_id.into_val(e),
            LoanStatus::WatchList.into_val(e),
            String::from_str(e, "new metadata uri").into_val(e),
        ],
    );
    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::WatchList);
    assert_eq!(
        s.registry.token_uri(&loan_id),
        String::from_str(e, "new metadata uri")
    );

    exec_via_access_manager(
        &s,
        &s.servicer,
        "update_mutable",
        vec![
            e,
            loan_id.into_val(e),
            LoanStatus::Performing.into_val(e),
            String::from_str(e, "back to performing").into_val(e),
        ],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Performing
    );
}

#[test]
fn update_mutable_cannot_change_status_while_approved() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry.try_update_mutable(
            &loan_id,
            &LoanStatus::Performing,
            &String::from_str(&s.env, "x"),
        ),
        Err(Ok(LoanRegistryError::WrongCurrentStatus.into()))
    );
    // A no-op status update (metadata only) is allowed.
    s.registry.update_mutable(
        &loan_id,
        &LoanStatus::Approved,
        &String::from_str(&s.env, "x"),
    );
}

#[test]
fn update_mutable_cannot_undefault() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "set_default",
        vec![&s.env, loan_id.into_val(&s.env)],
    );
    assert_eq!(
        s.registry.try_update_mutable(
            &loan_id,
            &LoanStatus::WatchList,
            &String::from_str(&s.env, "x"),
        ),
        Err(Ok(LoanRegistryError::WrongCurrentStatus.into()))
    );
}

// ################## disburse / undisburse ##################

#[test]
fn first_disburse_opens_epoch_and_activates() {
    let s = setup();
    let loan_id = draw_default_loan(&s);

    let half = DEFAULT_SENIOR_TRANCHE / 2;
    s.registry.disburse(&loan_id, &half);

    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.status, LoanStatus::Performing);
    assert_eq!(mutable.next_economics_epochs_id, 1);
    assert_eq!(mutable.disbursed, half);
    assert_eq!(s.registry.outstanding(&loan_id), half);
    assert_eq!(s.registry.outstanding_total(), half);
}

#[test]
fn disburse_rejects_non_minter() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    s.env.mock_auths(&[]);
    assert!(s.registry.try_disburse(&loan_id, &1000).is_err());
}

#[test]
fn disburse_rejects_exceeding_tranche() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry
            .try_disburse(&loan_id, &(DEFAULT_SENIOR_TRANCHE + 1)),
        Err(Ok(LoanRegistryError::DisbursementExceedsTranche.into()))
    );
}

#[test]
fn second_disburse_capitalizes_prior_interest() {
    let s = setup();
    let loan_id = draw_default_loan(&s);

    let half = DEFAULT_SENIOR_TRANCHE / 2;
    s.registry.disburse(&loan_id, &half);

    s.env.ledger().set_timestamp(YEAR as u64);
    // Half the tranche outstanding for a full year at 10%: 5% of 1e9 = 50M.
    assert_eq!(s.registry.accrued_interest(&loan_id), 50_000_000);

    s.registry.disburse(&loan_id, &half);
    let mutable = s.registry.mutable_loan_data(&loan_id);
    assert_eq!(mutable.next_economics_epochs_id, 2);
    assert_eq!(mutable.disbursed, DEFAULT_SENIOR_TRANCHE);
    // Capitalizing is interest-neutral: still 50M right after the second draw.
    assert_eq!(s.registry.accrued_interest(&loan_id), 50_000_000);
    assert_eq!(s.registry.outstanding_total(), DEFAULT_SENIOR_TRANCHE);
}

#[test]
fn undisburse_reverses_a_disbursement() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    let half = DEFAULT_SENIOR_TRANCHE / 2;
    let index = s.registry.disburse(&loan_id, &half);

    s.registry.undisburse(&loan_id, &index, &half);
    assert_eq!(s.registry.mutable_loan_data(&loan_id).disbursed, 0);
    assert_eq!(s.registry.outstanding(&loan_id), 0);
    assert_eq!(s.registry.outstanding_total(), 0);
    // Status stays Performing: undisburse never reverts it.
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Performing
    );
}

#[test]
fn undisburse_rejects_exceeding_remaining() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    // Two draws: undisbursing more than the named one's remaining, but
    // still within total outstanding, must hit AmountExceedsRemaining
    // rather than AmountExceedsOutstanding.
    s.registry.disburse(&loan_id, &300_000_000);
    let second = s.registry.disburse(&loan_id, &200_000_000);
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &second, &250_000_000),
        Err(Ok(LoanRegistryError::AmountExceedsRemaining.into()))
    );
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &2, &1),
        Err(Ok(LoanRegistryError::NoDisbursements.into()))
    );
}

#[test]
fn undisburse_reverses_the_named_disbursement_not_the_latest() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    let first = s.registry.disburse(&loan_id, &50);
    let second = s.registry.disburse(&loan_id, &100);
    assert_eq!((first, second), (0, 1));

    s.registry.undisburse(&loan_id, &first, &50);
    let list = s.registry.disbursements(&loan_id);
    assert_eq!(list.len(), 2);
    assert_eq!(
        (
            list.get(0).unwrap().remaining,
            list.get(1).unwrap().remaining
        ),
        (0, 100)
    );
    // Reversed in full, but the index still names it.
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &first, &1),
        Err(Ok(LoanRegistryError::AmountExceedsRemaining.into()))
    );
    assert_eq!(s.registry.mutable_loan_data(&loan_id).disbursed, 100);
}

#[test]
fn undisburse_rejects_carved_out_loans() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    // The pocket holds PLUSD for the full outstanding: shrinking it would
    // leave that PLUSD with nothing to release or burn it against.
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &0, &1),
        Err(Ok(LoanRegistryError::CarvedOut.into()))
    );
}

#[test]
fn undisburse_rejects_while_approved() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    assert_eq!(
        s.registry.try_undisburse(&loan_id, &0, &1),
        Err(Ok(LoanRegistryError::WrongCurrentStatus.into()))
    );
}

// ################## record_payment / unrecord_payment ##################

#[test]
fn record_payment_accrues_and_records() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);

    s.env.ledger().set_timestamp(YEAR as u64);
    let expected_interest = u128::from(DEFAULT_RATE) * DEFAULT_SENIOR_TRANCHE / ONE;
    assert_eq!(s.registry.accrued_interest(&loan_id), expected_interest);
    assert_eq!(expected_interest, 100_000_000);

    let repayment = RepaymentData {
        offtaker_received: 72_500_000,
        senior_principal_repaid: 10_000_000,
        senior_interest: 50_000_000,
        equity_distributed: 0,
        mgmt_fee: 10_000_000,
        perf_fee: 2_500_000,
        oet_alloc: 0,
    };
    let repayment_id = s.registry.record_payment(&loan_id, &repayment);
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
    assert_eq!(
        s.registry.outstanding(&loan_id),
        DEFAULT_SENIOR_TRANCHE - 10_000_000
    );
    // accrued_interest also nets out recorded mgmt_fee/perf_fee, not just
    // senior_interest: 100M - (50M + 10M + 2.5M) = 37.5M.
    assert_eq!(s.registry.accrued_interest(&loan_id), 37_500_000);
}

#[test]
fn record_payment_rejects_wrong_sum() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let mut bad = default_repayment();
    bad.offtaker_received = 100;
    bad.senior_principal_repaid = 200;
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::WrongRepaymentData.into()))
    );
}

#[test]
fn record_payment_rejects_interest_exceeding_accrued() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);

    let mut bad = default_repayment();
    bad.senior_interest = 100_000_001;
    bad.offtaker_received = bad.senior_interest;
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::InterestExceedsMax.into()))
    );
}

#[test]
fn record_payment_rejects_fees_over_cap() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);

    // senior_interest 50M + mgmt_fee 10M + perf_fee 2.5M => fee base 62.5M,
    // cap at 20% = 12.5M exactly. oet_alloc pushes 1 over.
    let mut bad = RepaymentData {
        offtaker_received: 62_500_001,
        senior_principal_repaid: 0,
        senior_interest: 50_000_000,
        equity_distributed: 0,
        mgmt_fee: 10_000_000,
        perf_fee: 2_500_000,
        oet_alloc: 1,
    };
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::FeesExceedCap.into()))
    );

    // Exactly at the cap succeeds.
    bad.oet_alloc = 0;
    bad.offtaker_received = 62_500_000;
    s.registry.record_payment(&loan_id, &bad);
}

#[test]
fn record_payment_rejects_repaid_exceeding_disbursed() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    // Only half drawn.
    s.registry.disburse(&loan_id, &(DEFAULT_SENIOR_TRANCHE / 2));

    let mut bad = default_repayment();
    bad.senior_principal_repaid = DEFAULT_SENIOR_TRANCHE / 2 + 1;
    bad.offtaker_received = bad.senior_principal_repaid;
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::RepaidExceedsDisbursed.into()))
    );
}

#[test]
fn record_payment_rejects_offtaker_ceiling_breach() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);

    // Max principal + max interest + a large equity distribution (untouched
    // by the fee cap) pushes cumulative offtaker receipts past the facility.
    let bad = RepaymentData {
        offtaker_received: 1_300_000_000,
        senior_principal_repaid: DEFAULT_SENIOR_TRANCHE,
        senior_interest: 100_000_000,
        equity_distributed: 200_000_000,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    };
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &bad),
        Err(Ok(LoanRegistryError::OfftakerExceedsPrice.into()))
    );
}

#[test]
fn record_payment_on_default_allows_recovery_and_rejects_fees() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "set_default",
        vec![&s.env, loan_id.into_val(&s.env)],
    );

    // Fees are not allowed once Default.
    let mut with_fee = default_repayment();
    with_fee.mgmt_fee = 1;
    with_fee.offtaker_received = 1;
    assert_eq!(
        s.registry.try_record_payment(&loan_id, &with_fee),
        Err(Ok(LoanRegistryError::NonZeroOnDefault.into()))
    );

    // A pure principal recovery is allowed.
    let mut recovery = default_repayment();
    recovery.senior_principal_repaid = 1_000_000;
    recovery.offtaker_received = 1_000_000;
    s.registry.record_payment(&loan_id, &recovery);
    assert_eq!(
        s.registry.outstanding(&loan_id),
        DEFAULT_SENIOR_TRANCHE - 1_000_000
    );
}

#[test]
fn unrecord_payment_reverses_state() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);

    let mut repayment = default_repayment();
    repayment.senior_principal_repaid = 10_000_000;
    repayment.offtaker_received = 10_000_000;
    let repayment_id = s.registry.record_payment(&loan_id, &repayment);

    let outstanding_before_reversal = s.registry.outstanding(&loan_id);
    let reversed = s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert_eq!(reversed, repayment);
    assert_eq!(
        s.registry.outstanding(&loan_id),
        outstanding_before_reversal + 10_000_000
    );
    assert_eq!(
        s.registry
            .cumulative_repayment_data(&loan_id)
            .senior_principal_repaid,
        0
    );
    assert!(s.registry.is_repayment_reversed(&loan_id, &repayment_id));
}

#[test]
fn unrecord_payment_rejects_double_reversal() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let repayment_id = s.registry.record_payment(&loan_id, &default_repayment());

    s.registry.unrecord_payment(&loan_id, &repayment_id);
    assert_eq!(
        s.registry.try_unrecord_payment(&loan_id, &repayment_id),
        Err(Ok(LoanRegistryError::RepaymentAlreadyReversed.into()))
    );
}

// ################## default / write_down / cure ##################

#[test]
fn set_default_carves_out_outstanding() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    let money = s.registry.loan_money(&loan_id);
    assert_eq!(s.registry.status(&loan_id), LoanStatus::Default);
    assert!(money.carved_out);
    // Nothing leaves outstanding: the PLUSD moves, the claim stays.
    assert_eq!(money.outstanding, DEFAULT_SENIOR_TRANCHE);
    assert_eq!(s.registry.outstanding_total(), DEFAULT_SENIOR_TRANCHE);
    assert_eq!(s.registry.unabsorbed_total(), 0);
    assert_eq!(
        MockStakedPlusdClient::new(e, &s.registry.staked_plusd()).calls(),
        1
    );
}

#[test]
fn set_default_does_not_count_what_the_vault_could_not_move() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    let short_vault = deploy_mock_staked_plusd(e, 1_000_000);
    exec_via_access_manager(
        &s,
        &s.admin,
        "set_staked_plusd",
        vec![e, short_vault.into_val(e)],
    );
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    // Not a loss yet: it may be recovered. `write_down` counts it (once) if
    // it is not.
    assert_eq!(s.registry.unabsorbed_total(), 0);
}

#[test]
fn cure_keeps_pocket_and_redefault_does_not_carve_again() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    s.registry.disburse(&loan_id, &(DEFAULT_SENIOR_TRANCHE / 2));
    let e = &s.env;

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    exec_via_access_manager(&s, &s.servicer, "cure", vec![e, loan_id.into_val(e)]);
    assert_eq!(s.registry.status(&loan_id), LoanStatus::WatchList);
    assert!(s.registry.loan_money(&loan_id).carved_out);

    // No new money into a loan whose PLUSD sits in a pocket.
    assert_eq!(
        s.registry.try_disburse(&loan_id, &1),
        Err(Ok(LoanRegistryError::CarvedOut.into()))
    );

    // A cured loan can be defaulted again; its pocket is reused.
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    assert_eq!(s.registry.status(&loan_id), LoanStatus::Default);
    assert_eq!(
        MockStakedPlusdClient::new(e, &s.registry.staked_plusd()).calls(),
        1
    );
}

#[test]
fn write_down_reduces_outstanding_and_burns_from_pocket() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "write_down",
        vec![e, loan_id.into_val(e), 3_000_000u128.into_val(e)],
    );

    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).written_down,
        3_000_000
    );
    assert_eq!(
        s.registry.outstanding(&loan_id),
        DEFAULT_SENIOR_TRANCHE - 3_000_000
    );
    assert_eq!(
        s.registry.outstanding_total(),
        DEFAULT_SENIOR_TRANCHE - 3_000_000
    );
    assert_eq!(s.registry.unabsorbed_total(), 0); // mock pocket burns it all
}

#[test]
fn write_down_tracks_unabsorbed_total() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    // The pocket holds 1M less than each write-down asks to burn.
    let short_pocket = deploy_mock_pocket(&s.env, 1_000_000);
    exec_via_access_manager(
        &s,
        &s.admin,
        "set_pocket",
        vec![e, short_pocket.into_val(e)],
    );

    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "write_down",
        vec![e, loan_id.into_val(e), 3_000_000u128.into_val(e)],
    );

    assert_eq!(s.registry.unabsorbed_total(), 1_000_000);
}

#[test]
fn write_down_rejects_exceeding_outstanding() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "write_down"),
        &vec![
            e,
            loan_id.into_val(e),
            (DEFAULT_SENIOR_TRANCHE + 1).into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn adjust_interest_applies_signed_delta() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);
    let base = s.registry.accrued_interest(&loan_id);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "adjust_interest",
        vec![
            e,
            loan_id.into_val(e),
            (-1_000_000i128).into_val(e),
            BytesN::<32>::from_array(e, &[1u8; 32]).into_val(e),
        ],
    );
    assert_eq!(s.registry.accrued_interest(&loan_id), base - 1_000_000);
}

// ################## close_loan / close_defaulted ##################

#[test]
fn close_loan_cancelled_requires_zero_net_disbursed() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    let e = &s.env;

    // Never disbursed: Cancelled succeeds directly.
    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_loan",
        vec![e, loan_id.into_val(e), ClosureReason::Cancelled.into_val(e)],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Closed
    );

    // A loan with a net outstanding draw can't be Cancelled.
    let other_id = draw_default_loan(&s);
    s.registry.disburse(&other_id, &1_000);
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "close_loan"),
        &vec![
            e,
            other_id.into_val(e),
            ClosureReason::Cancelled.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());

    // Fully undisbursed back to zero: Cancelled now succeeds.
    s.registry.undisburse(&other_id, &0, &1_000);
    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_loan",
        vec![
            e,
            other_id.into_val(e),
            ClosureReason::Cancelled.into_val(e),
        ],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&other_id).status,
        LoanStatus::Closed
    );
}

#[test]
fn close_loan_waives_residual_within_max() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    s.env.ledger().set_timestamp(1);
    // 1 second of accrual at 10% APY on 1e9 is well under DEFAULT_MAX_RESIDUAL.
    let mut repay = default_repayment();
    repay.senior_principal_repaid = DEFAULT_SENIOR_TRANCHE;
    repay.offtaker_received = DEFAULT_SENIOR_TRANCHE;
    s.registry.record_payment(&loan_id, &repay);
    assert_eq!(s.registry.outstanding(&loan_id), 0);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_loan",
        vec![
            e,
            loan_id.into_val(e),
            ClosureReason::EarlyRepayment.into_val(e),
        ],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Closed
    );
}

#[test]
fn close_loan_rejects_residual_above_max() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    s.env.ledger().set_timestamp(YEAR as u64);
    let mut repay = default_repayment();
    repay.senior_principal_repaid = DEFAULT_SENIOR_TRANCHE;
    repay.offtaker_received = DEFAULT_SENIOR_TRANCHE;
    s.registry.record_payment(&loan_id, &repay);
    // Full year of interest (100M) never got paid off: way above max_residual.
    assert!(s.registry.accrued_interest(&loan_id) > DEFAULT_MAX_RESIDUAL);

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "close_loan"),
        &vec![
            e,
            loan_id.into_val(e),
            ClosureReason::ScheduledMaturity.into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn close_defaulted_requires_zero_outstanding() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "close_defaulted"),
        &vec![e, loan_id.into_val(e), ClosureReason::Default.into_val(e)],
        &s.servicer,
    );
    assert!(result.is_err());

    exec_via_access_manager(
        &s,
        &s.servicer,
        "write_down",
        vec![e, loan_id.into_val(e), DEFAULT_SENIOR_TRANCHE.into_val(e)],
    );
    assert_eq!(s.registry.outstanding(&loan_id), 0);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "close_defaulted",
        vec![e, loan_id.into_val(e), ClosureReason::Default.into_val(e)],
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Closed
    );
}

// ################## rollover / amend_economics ##################

#[test]
fn rollover_before_maturity_is_rejected() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    let result = s.access_manager.try_execute(
        &s.registry.address,
        &Symbol::new(e, "rollover"),
        &vec![
            e,
            loan_id.into_val(e),
            DEFAULT_RATE.into_val(e),
            (2 * YEAR as u64).into_val(e),
        ],
        &s.servicer,
    );
    assert!(result.is_err());
}

#[test]
fn rollover_after_maturity_never_changes_status() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;

    exec_via_access_manager(
        &s,
        &s.servicer,
        "update_mutable",
        vec![
            e,
            loan_id.into_val(e),
            LoanStatus::WatchList.into_val(e),
            String::from_str(e, "watch").into_val(e),
        ],
    );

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
    // Still WatchList: rollover no longer resets status to Performing.
    assert_eq!(mutable.status, LoanStatus::WatchList);
    assert_eq!(mutable.current_maturity_timestamp, new_maturity);
    assert_eq!(mutable.next_economics_epochs_id, 2);
}

#[test]
fn amend_economics_works_before_first_disburse() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    let e = &s.env;

    let new_rate = ONE as u32 / 5; // 20%
    exec_via_access_manager(
        &s,
        &s.servicer,
        "amend_economics",
        vec![
            e,
            loan_id.into_val(e),
            new_rate.into_val(e),
            (2 * YEAR as u64).into_val(e),
        ],
    );
    // No epoch yet: amending while Approved doesn't open one.
    assert_eq!(
        s.registry
            .mutable_loan_data(&loan_id)
            .next_economics_epochs_id,
        0
    );
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Approved
    );

    // The amended rate applies once epoch 0 finally opens.
    disburse_full(&s, loan_id);
    s.env.ledger().set_timestamp(YEAR as u64);
    assert_eq!(
        s.registry.accrued_interest(&loan_id),
        u128::from(new_rate) * DEFAULT_SENIOR_TRANCHE / ONE
    );
}

#[test]
fn amend_economics_allowed_on_default() {
    let s = setup();
    let loan_id = draw_default_loan(&s);
    disburse_full(&s, loan_id);
    let e = &s.env;
    exec_via_access_manager(&s, &s.servicer, "set_default", vec![e, loan_id.into_val(e)]);

    exec_via_access_manager(
        &s,
        &s.servicer,
        "amend_economics",
        vec![
            e,
            loan_id.into_val(e),
            DEFAULT_RATE.into_val(e),
            (2 * YEAR as u64).into_val(e),
        ],
    );
    // Status untouched.
    assert_eq!(
        s.registry.mutable_loan_data(&loan_id).status,
        LoanStatus::Default
    );
}
