//! A loan's default end to end, with the real contracts: wires in, disburse,
//! `set_default` carving the loan's PLUSD out of the vault into its pocket,
//! a recovery released to the snapshot holders, a write-down burned from the
//! pocket, claims, the reversal of a recovery, the proceeds of enforced
//! security booked as a recovery, and the interest a reversed principal
//! repayment restores. After every step PLUSD
//! supply equals the minter's `total_assets`, and the capital wallet's
//! `DEBT<nnnn>` follows the loan's outstanding through the minter's syncs.

use access_manager::{AccessManager, AccessManagerClient};
use deal_token_factory::{DealTokenFactory, DealTokenFactoryClient};
use loan_registry::{
    ClosureReason, ImmutableLoanData, LoanRegistry, LoanRegistryClient, LoanStatus,
    MAX_RESTORE_EPOCHS, ONE,
};
use minter::{Minter, MinterClient, RateLimitConfig, RepaymentData, FEE_DELAY, YIELD_EPOCH};
use pocket::{Pocket, PocketClient};
use security_registry::{
    Control, ControlKind, NewRecord, PaymentTerm, Perfection, Protection, RecordStatus,
    SecurityRegistry, SecurityRegistryClient, Terms, Unit,
};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient, StakedPlusdError};
use stellar_contract_utils::pausable::PausableError;

use crate::constants::{DAY, VAULT_DECIMALS_OFFSET};
use crate::full_user_flow::{assert_within_simulation, Usage};

use soroban_sdk::{
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, Error, IntoVal, InvokeError, MuxedAddress, String, Symbol,
    TryFromVal, Val, Vec,
};

const UNIT: i128 = 10_000_000;
const YEAR: u64 = 31_557_600;
const TRANCHE: u128 = 1_000 * UNIT as u128;
const RATE: u32 = 100_000; // 10%

struct Setup<'a> {
    env: Env,
    admin: Address,
    am: AccessManagerClient<'a>,
    plusd: TokenClient<'a>,
    plusd_addr: Address,
    treasury: Address,
    vault: StakedPipelineUSDClient<'a>,
    registry: LoanRegistryClient<'a>,
    pocket: PocketClient<'a>,
    minter: MinterClient<'a>,
    factory: DealTokenFactoryClient<'a>,
    security: SecurityRegistryClient<'a>,
    debt_issuer: Address,
    capital_wallet: Address,
    holders: std::vec::Vec<Address>,
}

impl<'a> Setup<'a> {
    fn exec(&self, target: &Address, func: &str, args: Vec<Val>) -> Val {
        self.am
            .execute(target, &Symbol::new(&self.env, func), &args, &self.admin)
    }

    /// `exec` that returns how the call failed instead of panicking. The
    /// value is dropped, so results compare with `assert_eq!`.
    fn try_exec(
        &self,
        target: &Address,
        func: &str,
        args: Vec<Val>,
    ) -> Result<(), Result<Error, InvokeError>> {
        self.am
            .try_execute(target, &Symbol::new(&self.env, func), &args, &self.admin)
            .map(|_| ())
    }

    fn whitelist(&self, who: &Address) {
        let e = &self.env;
        self.exec(
            &self.plusd_addr,
            "set_authorized",
            vec![e, who.into_val(e), true.into_val(e)],
        );
    }

    fn lp(&mut self) -> Address {
        let lp = Address::generate(&self.env);
        self.whitelist(&lp);
        self.holders.push(lp.clone());
        lp
    }

    fn wire_in(&self, lp: &Address, amount: i128, ref_n: u32) {
        self.minter
            .record_wire_in(&self.admin, lp, &amount, &0, &h(&self.env, ref_n));
    }

    /// The capital wallet's DEBT for the loan equals its outstanding.
    fn assert_debt_mirrors(&self, loan_id: u32) {
        let debt = TokenClient::new(&self.env, &self.factory.deal(&loan_id).debt);
        assert_eq!(
            debt.balance(&self.capital_wallet) as u128,
            self.registry.outstanding(&loan_id)
        );
    }

    /// PLUSD supply (the sum over every holder, the minter's pending yield
    /// included) plus the fees not yet minted must equal the minter's
    /// `total_assets`: rule 1.
    fn assert_invariant(&self) {
        let supply: i128 = self.holders.iter().map(|a| self.plusd.balance(a)).sum();
        assert_eq!(
            supply + self.minter.pending_fees(),
            self.minter.total_assets()
        );
    }
}

/// A distinct non-zero hash for each `n`.
fn h(e: &Env, n: u32) -> BytesN<32> {
    let mut bytes = [0xA5; 32];
    bytes[..4].copy_from_slice(&n.to_be_bytes());
    BytesN::from_array(e, &bytes)
}

/// A classic issuer account with the flags `issuer-init` sets.
fn issuer(e: &Env) -> Address {
    let sac = e.register_stellar_asset_contract_v2(Address::generate(e));
    for flag in [
        IssuerFlags::RequiredFlag,
        IssuerFlags::RevocableFlag,
        IssuerFlags::ClawbackEnabledFlag,
    ] {
        sac.issuer().set_flag(flag);
    }
    sac.issuer().address()
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    let e = &env;

    let admin = Address::generate(e);
    let treasury = Address::generate(e);
    let am_addr = env.register(AccessManager, (admin.clone(),));
    let am = AccessManagerClient::new(e, &am_addr);

    let plusd_sac = env.register_stellar_asset_contract_v2(Address::generate(e));
    plusd_sac.issuer().set_flag(IssuerFlags::RequiredFlag);
    plusd_sac.issuer().set_flag(IssuerFlags::RevocableFlag);
    let plusd_addr = plusd_sac.address();
    StellarAssetClient::new(e, &plusd_addr).set_admin(&am_addr);
    let usdc = env
        .register_stellar_asset_contract_v2(Address::generate(e))
        .address();

    let vault_addr = env.register(
        StakedPipelineUSD,
        (
            am_addr.clone(),
            String::from_str(e, "Staked Pipeline USD"),
            String::from_str(e, "sPLUSD"),
            plusd_addr.clone(),
            VAULT_DECIMALS_OFFSET,
        ),
    );
    // The pocket names the registry and the minter, which both take the pocket
    // at construction: deploy it with placeholders, then set its reporters.
    let pocket_addr = env.register(
        Pocket,
        (
            am_addr.clone(),
            vault_addr.clone(),
            Address::generate(e),
            Address::generate(e),
        ),
    );
    let registry_addr = env.register(
        LoanRegistry,
        (
            am_addr.clone(),
            String::from_str(e, "Pipeline Loan Registry"),
            String::from_str(e, "PLLR"),
            vault_addr.clone(),
            pocket_addr.clone(),
        ),
    );
    let security_addr = env.register(SecurityRegistry, (am_addr.clone(), registry_addr.clone()));
    let debt_issuer = issuer(e);
    let factory_addr = env.register(
        DealTokenFactory,
        (am_addr.clone(), registry_addr.clone(), debt_issuer.clone()),
    );
    let capital_wallet = Address::generate(e);
    let minter_addr = env.register(
        Minter,
        (
            am_addr.clone(),
            vault_addr.clone(),
            registry_addr.clone(),
            treasury.clone(),
            factory_addr.clone(),
            pocket_addr.clone(),
            usdc,
            RateLimitConfig {
                tx_limit: 1_000_000 * UNIT,
                window_limit: 10_000_000 * UNIT,
                window: DAY,
                shift: 0,
            },
        ),
    );
    let s = Setup {
        plusd: TokenClient::new(e, &plusd_addr),
        vault: StakedPipelineUSDClient::new(e, &vault_addr),
        registry: LoanRegistryClient::new(e, &registry_addr),
        pocket: PocketClient::new(e, &pocket_addr),
        minter: MinterClient::new(e, &minter_addr),
        factory: DealTokenFactoryClient::new(e, &factory_addr),
        security: SecurityRegistryClient::new(e, &security_addr),
        debt_issuer,
        capital_wallet: capital_wallet.clone(),
        holders: std::vec![
            vault_addr.clone(),
            pocket_addr.clone(),
            minter_addr.clone(),
            treasury.clone(),
        ],
        env: env.clone(),
        admin,
        am,
        plusd_addr,
        treasury,
    };

    // The minter mints PLUSD through the access-manager (unmapped functions
    // fall to the admin role, which it is granted here).
    let admin_role: Symbol = s.am.admin_role();
    s.am.grant_role(&admin_role, &minter_addr, &0, &s.admin);

    // `register_deal` is a TRUSTEE function; the DEBT issuer, which signs each
    // SAC's admin handover, is a trustee.
    let trustee = Symbol::new(e, "TRUSTEE");
    s.am.set_target_function_role(
        &factory_addr,
        &vec![e, Symbol::new(e, "register_deal")],
        &trustee,
        &s.admin,
    );
    s.am.grant_role(&trustee, &s.debt_issuer, &0, &s.admin);

    s.exec(
        &pocket_addr,
        "set_reporters",
        vec![
            e,
            vault_addr.into_val(e),
            registry_addr.into_val(e),
            minter_addr.into_val(e),
        ],
    );
    for (func, arg) in [
        ("set_minter", minter_addr.into_val(e)),
        ("set_capital_wallet", capital_wallet.into_val(e)),
        ("set_max_fee_bps", 5_000u32.into_val(e)),
        ("set_max_residual", (100 * UNIT as u128).into_val(e)),
    ] {
        s.exec(&registry_addr, func, vec![e, arg]);
    }
    s.exec(
        &vault_addr,
        "set_reporters",
        vec![
            e,
            registry_addr.into_val(e),
            minter_addr.into_val(e),
            pocket_addr.into_val(e),
        ],
    );
    for who in [&minter_addr, &vault_addr, &pocket_addr, &s.treasury] {
        s.whitelist(who);
    }
    env.ledger().set_sequence_number(100);
    s
}

fn draw_and_disburse(s: &Setup, amount: i128) -> u32 {
    draw_and_disburse_sized(s, TRANCHE, amount)
}

/// A loan with a senior tranche of `tranche`, `amount` of it disbursed.
fn draw_and_disburse_sized(s: &Setup, tranche: u128, amount: i128) -> u32 {
    let e = &s.env;
    let economics = ImmutableLoanData {
        borrower_ref: h(e, 9),
        original_facility_size: tranche,
        original_senior_tranche: tranche,
        original_equity_tranche: 0,
        original_offtaker_price: 2 * tranche,
        senior_interest_rate: RATE,
        origination_date: 0,
        original_maturity_date: YEAR,
    };
    let loan_id = u32::try_from_val(
        e,
        &s.exec(
            &s.registry.address,
            "draw_loan",
            vec![
                e,
                String::from_str(e, "uri").into_val(e),
                economics.into_val(e),
            ],
        ),
    )
    .unwrap();
    // `new-deal`: the issuer registers; the factory deploys DEBT and takes it.
    s.am.execute(
        &s.factory.address,
        &Symbol::new(e, "register_deal"),
        &vec![e, loan_id.into_val(e)],
        &s.debt_issuer,
    );
    s.exec(
        &s.minter.address,
        "disburse",
        vec![
            e,
            loan_id.into_val(e),
            amount.into_val(e),
            0u64.into_val(e),
            h(e, 50 + loan_id).into_val(e),
        ],
    );
    loan_id
}

fn recovery(principal: i128, interest: i128) -> RepaymentData {
    RepaymentData {
        offtaker_received: (principal + interest) as u128,
        senior_principal_repaid: principal as u128,
        senior_interest: interest as u128,
        equity_distributed: 0,
        mgmt_fee: 0,
        perf_fee: 0,
        oet_alloc: 0,
    }
}

fn reverse_repay(s: &Setup, loan_id: u32, repayment_id: u32, ref_hash: BytesN<32>) {
    let e = &s.env;
    s.exec(
        &s.minter.address,
        "reverse_repay",
        vec![
            e,
            loan_id.into_val(e),
            repayment_id.into_val(e),
            ref_hash.into_val(e),
        ],
    );
}

fn loan_call(s: &Setup, func: &str, loan_id: u32, extra: Option<Val>) {
    let e = &s.env;
    let mut args = vec![e, loan_id.into_val(e)];
    if let Some(v) = extra {
        args.push_back(v);
    }
    s.exec(&s.registry.address, func, args);
}

#[test]
fn default_recovery_write_down_and_claims() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    let b = s.lp();
    let c = s.lp();
    s.wire_in(&a, 600 * UNIT, 1);
    s.wire_in(&b, 400 * UNIT, 2);
    let loan_id = draw_and_disburse(&s, 500 * UNIT);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);

    // Default at ledger 200, a year in: the loan's 500 leaves the vault.
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);
    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.snapshot_ledger, p.held), (200, 500 * UNIT));
    assert_eq!(p.supply_at_snapshot, s.vault.total_supply());
    assert_eq!(s.vault.total_assets(), 500 * UNIT);
    assert!(s.registry.loan_money(&loan_id).carved_out);
    assert_eq!(s.registry.unabsorbed_total(), 0);
    s.assert_invariant();

    // b's shares move to c after the snapshot: c gets nothing from the pocket.
    e.ledger().set_sequence_number(201);
    s.vault
        .transfer(&b, MuxedAddress::from(c.clone()), &s.vault.balance(&b));

    // A recovery of 200 principal + 10 interest goes to the pocket, not the vault.
    s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(200 * UNIT, 10 * UNIT),
        &0,
        &h(&e, 3),
        &0,
    );
    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.held, p.released_total), (300 * UNIT, 210 * UNIT));
    assert_eq!(s.vault.total_assets(), 500 * UNIT);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);

    // Write down 100: burned from what the pocket still holds.
    loan_call(
        &s,
        "write_down",
        loan_id,
        Some((100 * UNIT as u128).into_val(&e)),
    );
    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.held, p.burned_total), (200 * UNIT, 100 * UNIT));
    assert_eq!(s.registry.outstanding(&loan_id), 200 * UNIT as u128);
    s.assert_invariant();

    // Snapshot holders claim 60 / 40 of the 210 released.
    assert_eq!(s.pocket.claim(&a, &loan_id), 126 * UNIT);
    assert_eq!(s.pocket.claim(&b, &loan_id), 84 * UNIT);
    assert_eq!(s.pocket.claim(&c, &loan_id), 0);
    s.assert_invariant();

    // Write off the rest and close.
    loan_call(
        &s,
        "write_down",
        loan_id,
        Some((200 * UNIT as u128).into_val(&e)),
    );
    loan_call(
        &s,
        "close_defaulted",
        loan_id,
        Some(ClosureReason::Default.into_val(&e)),
    );
    assert_eq!(s.registry.status(&loan_id), LoanStatus::Closed);
    assert_eq!(s.plusd.balance(&s.pocket.address), 0);
    assert_eq!(s.registry.unabsorbed_total(), 0);
    s.assert_invariant();
}

#[test]
fn reversing_a_recovery_restores_the_pocket() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 500 * UNIT);
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);

    let repayment_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(200 * UNIT, 10 * UNIT),
        &0,
        &h(&e, 3),
        &0,
    );
    reverse_repay(&s, loan_id, repayment_id, h(&e, 4));

    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.held, p.released_total), (500 * UNIT, 0));
    assert_eq!(s.plusd.balance(&s.pocket.address), 500 * UNIT);
    assert_eq!(s.registry.outstanding(&loan_id), 500 * UNIT as u128);
    assert_eq!(s.pocket.claimable(&a, &loan_id), 0);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);
}

#[test]
fn cured_loan_repayments_still_go_to_the_pocket() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 500 * UNIT);
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);
    loan_call(&s, "cure", loan_id, None);

    // Fees are allowed again on WatchList; interest and principal go to the pocket.
    let mut r = recovery(500 * UNIT, 40 * UNIT);
    r.mgmt_fee = 5 * UNIT as u128;
    r.offtaker_received += 5 * UNIT as u128;
    let repayment_id = s.minter.repay(&s.admin, &loan_id, &r, &0, &h(&e, 3), &0);

    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.held, p.released_total), (0, 540 * UNIT));
    assert_eq!(s.minter.pending_fees(), 5 * UNIT);
    assert_eq!(s.pocket.claim(&a, &loan_id), 540 * UNIT);
    s.assert_invariant();

    // The fee is staked for the treasury once `FEE_DELAY` has passed.
    e.ledger().set_sequence_number(201);
    e.ledger().set_timestamp(YEAR + FEE_DELAY);
    s.minter.stake_fee(&loan_id, &repayment_id);
    assert!(s.vault.balance(&s.treasury) > 0);
    s.assert_invariant();
}

/// A fee-bearing repayment on one loan, another loan's default, then the
/// repayment bounces. The fee was never minted, so the treasury holds no
/// shares in the default's snapshot, and the LPs get the whole recovery.
#[test]
fn a_reversed_fee_never_reaches_a_default_snapshot() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let paying = draw_and_disburse(&s, 300 * UNIT);
    let defaulting = draw_and_disburse(&s, 500 * UNIT);

    // A year in: 20 interest and a 20 fee on the paying loan.
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    let mut r = recovery(0, 20 * UNIT);
    r.mgmt_fee = 20 * UNIT as u128;
    r.offtaker_received += 20 * UNIT as u128;
    let repayment_id = s.minter.repay(&s.admin, &paying, &r, &0, &h(&e, 3), &0);
    assert_eq!(s.vault.balance(&s.treasury), 0);
    s.assert_invariant();

    // The other loan defaults: its 500 leaves the vault, owned by a alone.
    e.ledger().set_sequence_number(300);
    loan_call(&s, "set_default", defaulting, None);
    let p = s.pocket.pocket(&defaulting);
    assert_eq!(p.supply_at_snapshot, s.vault.balance(&a));
    assert_eq!(s.vault.balance_at(&s.treasury, &300), 0);
    s.assert_invariant();

    // The repayment bounces: its fee is dropped, nothing leaves the vault.
    e.ledger().set_sequence_number(301);
    reverse_repay(&s, paying, repayment_id, h(&e, 4));
    assert_eq!(s.minter.pending_fees(), 0);
    assert_eq!(s.vault.total_assets(), 500 * UNIT);
    s.assert_invariant();

    // The defaulted loan is recovered in full, all of it a's: a is whole.
    e.ledger().set_sequence_number(302);
    s.minter.repay(
        &s.admin,
        &defaulting,
        &recovery(500 * UNIT, 0),
        &0,
        &h(&e, 5),
        &0,
    );
    assert_eq!(s.pocket.claimable(&s.treasury, &defaulting), 0);
    assert_eq!(s.pocket.claim(&a, &defaulting), 500 * UNIT);
    assert_eq!(s.vault.preview_redeem(&s.vault.balance(&a)), 500 * UNIT);
    s.assert_invariant();
}

#[test]
fn enforced_security_is_a_recovery_and_default_works_with_the_vault_paused() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 500 * UNIT);
    let sec = s.security.address.clone();

    let agent = Address::generate(&e);
    let security_agent = Symbol::new(&e, "SECURITY_AGENT");
    let mut functions = Vec::new(&e);
    for f in ["register", "perfect", "start_enforcement", "mark_enforced"] {
        functions.push_back(Symbol::new(&e, f));
    }
    s.am.set_target_function_role(&sec, &functions, &security_agent, &s.admin);
    s.am.grant_role(&security_agent, &agent, &0, &s.admin);
    s.exec(
        &sec,
        "set_terms",
        vec![
            &e,
            loan_id.into_val(&e),
            Terms {
                advance_ratio_bps: 8_000,
                margin_call_ratio_bps: 8_500,
                default_ratio_bps: 9_000,
                cure_period: 7 * DAY,
                price_stale_after: 2 * DAY,
                payment_term: PaymentTerm::OpenAccount,
                grace_period: 0,
                default_rate: 0,
                originator_fee_rate: 0,
                attestation_interval: 0,
                inspection_interval: 0,
                tolerance_bps: 50,
                grade_tolerance_bps: 100,
                margin_call_at: 0,
                default_breach_at: 0,
            }
            .into_val(&e),
        ],
    );

    // 60 MT and 40 MT, two lots under a CMA, marked at $10/MT: $1,000 of
    // collateral against $500 outstanding.
    let mut records = std::vec::Vec::new();
    for tonnes in [60, 40] {
        let record_id = s.security.register(
            &agent,
            &loan_id,
            &0,
            &NewRecord {
                protection: Protection::CollateralManagement,
                commodity: String::from_str(&e, "copper concentrate"),
                unit: Unit::Mt,
                reference_quantity: tonnes * UNIT,
                reference_grade: 0,
                region: String::from_str(&e, "Chile"),
                site_hash: h(&e, 64),
                control: Control {
                    kind: ControlKind::CollateralManager,
                    reference: String::from_str(&e, "CMA-1"),
                },
                perfection: Perfection::Registration,
                release_condition: h(&e, 62),
                docs: Vec::new(&e),
            },
        );
        s.security.perfect(&agent, &record_id, &h(&e, 63));
        s.exec(
            &sec,
            "revalue",
            vec![
                &e,
                record_id.into_val(&e),
                (10 * UNIT).into_val(&e),
                Symbol::new(&e, "LME").into_val(&e),
                h(&e, 60).into_val(&e),
            ],
        );
        records.push(record_id);
    }
    let (enforced, kept) = (records[0], records[1]);
    // Each record's NFT goes to the capital wallet, which holds the loan's.
    assert_eq!(s.security.owner_of(&enforced), s.capital_wallet);
    assert_eq!(s.security.balance(&s.capital_wallet), 2);
    assert_eq!(s.security.collateral_value(&loan_id), 1_000 * UNIT);
    assert_eq!(s.security.coverage(&loan_id), 20_000);

    // The spec's sequence: pause the vault, default, unpause.
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    s.exec(
        &s.vault.address,
        "pause",
        vec![&e, s.admin.clone().into_val(&e)],
    );
    loan_call(&s, "set_default", loan_id, None);
    assert_eq!(s.pocket.pocket(&loan_id).held, 500 * UNIT);
    assert!(s.vault.paused());
    assert_eq!(
        s.vault.try_deposit(&1, &a, &a, &a),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    s.exec(
        &s.vault.address,
        "unpause",
        vec![&e, s.admin.clone().into_val(&e)],
    );
    s.assert_invariant();

    // Enforce on the 60 MT; the proceeds come in as a recovery tagged with
    // the record.
    s.security.start_enforcement(&agent, &enforced);
    s.security.mark_enforced(&agent, &enforced, &h(&e, 65));
    let repayment_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(480 * UNIT, 20 * UNIT),
        &0,
        &h(&e, 61),
        &enforced,
    );
    assert_eq!(
        s.minter.repayment(&loan_id, &repayment_id).sale_id,
        enforced
    );
    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.held, p.released_total), (20 * UNIT, 500 * UNIT));
    assert_eq!(s.registry.outstanding(&loan_id), 20 * UNIT as u128);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);

    // The other 40 MT still count toward coverage of what is left.
    assert_eq!(s.security.record(&enforced).status, RecordStatus::Enforced);
    assert_eq!(s.security.balance(&s.capital_wallet), 1);
    assert_eq!(
        s.security.active_records(&loan_id),
        vec![&e, s.security.record(&kept)]
    );
    assert!(s.security.coverage(&loan_id) > 10_000);
}

// ################## REVERSED REPAYMENT INTEREST ##################

/// CASH_REPORTER books a 100 PLUSD principal repayment on day 1, then the
/// accrued interest daily, `interest_payments` times: each opens an epoch.
/// Returns the principal repayment's id and the time of the last payment.
fn principal_then_interest_payments(s: &Setup, loan_id: u32, interest_payments: u32) -> (u32, u64) {
    let e = &s.env;
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(DAY);
    let principal_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(100 * UNIT, 0),
        &0,
        &h(e, 1_000),
        &0,
    );
    for i in 1..=interest_payments {
        e.ledger().set_sequence_number(200 + i);
        e.ledger().set_timestamp(DAY + u64::from(i) * DAY);
        let interest = s.registry.accrued_interest(&loan_id) as i128;
        s.minter.repay(
            &s.admin,
            &loan_id,
            &recovery(0, interest),
            &0,
            &h(e, 1_000 + i),
            &0,
        );
    }
    (principal_id, DAY + u64::from(interest_payments) * DAY)
}

/// A reversal across `MAX_RESTORE_EPOCHS` epochs, the most it restores
/// interest over, reads one ledger entry per epoch. Through RISK_COUNCIL's
/// path it stays well inside mainnet's per-transaction footprint, which the
/// test environment enforces.
#[test]
fn reversal_at_the_epoch_cap_restores_interest_within_the_footprint() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 500 * UNIT);
    // The reversal opens the last epoch.
    let (principal_id, last) =
        principal_then_interest_payments(&s, loan_id, MAX_RESTORE_EPOCHS - 1);

    let reversal = last + DAY;
    e.ledger().set_sequence_number(300);
    e.ledger().set_timestamp(reversal);
    let before = s.registry.accrued_interest(&loan_id);
    reverse_repay(&s, loan_id, principal_id, h(&e, 9_999));
    let resources = e.cost_estimate().resources();
    let entries = resources.memory_read_entries + resources.disk_read_entries;
    // Mainnet also counts the Wasm of each contract called (the test's are
    // native): leave room for it under the limit of 100.
    assert!(entries <= 80, "{entries} ledger entries read");

    // The 100 PLUSD repaid on day 1, owed again until the reversal.
    let elapsed = u128::from(reversal - DAY);
    let restored =
        (100 * UNIT as u128 * u128::from(RATE) * elapsed).div_ceil(loan_registry::YEAR * ONE);
    assert_eq!(s.registry.accrued_interest(&loan_id) - before, restored);
    assert_eq!(s.registry.outstanding(&loan_id), 500 * UNIT as u128);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);
}

/// Far past the cap (100 epochs), the reversal still goes through, restoring
/// no interest: RISK_COUNCIL adds it with `adjust_interest`.
#[test]
fn reversal_far_past_the_epoch_cap_still_goes_through() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 500 * UNIT);
    let (principal_id, last) = principal_then_interest_payments(&s, loan_id, 100);

    e.ledger().set_sequence_number(400);
    e.ledger().set_timestamp(last + DAY);
    let before = s.registry.accrued_interest(&loan_id);
    reverse_repay(&s, loan_id, principal_id, h(&e, 9_999));

    assert_eq!(s.registry.accrued_interest(&loan_id), before);
    assert_eq!(s.registry.outstanding(&loan_id), 500 * UNIT as u128);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);
}

/// The audit finding's example (Certora), through the production path:
/// month 1's interest is booked, a 500 PLUSD principal repayment on day 10 of
/// month 2 is reversed by RISK_COUNCIL three days later, and CASH_REPORTER
/// then books month 2's interest in full: what a loan without the repayment
/// accrued.
#[test]
fn a_reversed_repayment_leaves_the_full_interest_bookable() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 2_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 1_000 * UNIT);
    let control = draw_and_disburse(&s, 1_000 * UNIT);
    let month = YEAR / 12;

    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(month);
    let month_1 = s.registry.accrued_interest(&control) as i128;
    for (i, id) in [loan_id, control].into_iter().enumerate() {
        s.minter.repay(
            &s.admin,
            &id,
            &recovery(0, month_1),
            &0,
            &h(&e, 100 + i as u32),
            &0,
        );
    }

    e.ledger().set_sequence_number(201);
    e.ledger().set_timestamp(month + 10 * DAY);
    let principal_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(500 * UNIT, 0),
        &0,
        &h(&e, 200),
        &0,
    );
    e.ledger().set_sequence_number(202);
    e.ledger().set_timestamp(month + 13 * DAY);
    reverse_repay(&s, loan_id, principal_id, h(&e, 201));

    e.ledger().set_sequence_number(203);
    e.ledger().set_timestamp(2 * month);
    let month_2 = s.registry.accrued_interest(&control) as i128;
    for (i, id) in [loan_id, control].into_iter().enumerate() {
        s.minter.repay(
            &s.admin,
            &id,
            &recovery(0, month_2),
            &0,
            &h(&e, 300 + i as u32),
            &0,
        );
    }
    assert_eq!(
        s.registry.cumulative_repayment_data(&loan_id),
        s.registry.cumulative_repayment_data(&control)
    );
    assert_eq!(
        s.registry.outstanding(&loan_id),
        s.registry.outstanding(&control)
    );
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);
}

/// An LP whose PLUSD sits outside the vault: wired in, then redeemed.
fn holder_outside_vault(s: &mut Setup, amount: i128, ref_n: u32) -> Address {
    let lp = s.lp();
    s.wire_in(&lp, amount, ref_n);
    s.vault.redeem(&s.vault.balance(&lp), &lp, &lp, &lp);
    assert_eq!(s.plusd.balance(&lp), amount);
    lp
}

/// Certora's case 1: the carve-out empties the vault, then a bank charge
/// is booked, then the loan is recovered in full. The charge is burned from
/// the stakers' PLUSD in the pocket, not spread over the PLUSD outside it.
#[test]
fn a_loss_after_the_carve_out_is_taken_from_the_pocket() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let b = holder_outside_vault(&mut s, 1_000 * UNIT, 2);
    let loan_id = draw_and_disburse(&s, 1_000 * UNIT);

    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);
    assert_eq!(s.vault.total_assets(), 0);
    s.assert_invariant();

    e.ledger().set_sequence_number(300);
    s.exec(
        &s.minter.address,
        "record_expense",
        vec![
            &e,
            (200 * UNIT).into_val(&e),
            0u64.into_val(&e),
            h(&e, 5).into_val(&e),
        ],
    );
    assert_eq!(s.pocket.pocket(&loan_id).held, 800 * UNIT);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    s.assert_invariant();

    e.ledger().set_sequence_number(400);
    s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(1_000 * UNIT, 0),
        &0,
        &h(&e, 6),
        &0,
    );
    assert_eq!(s.pocket.claim(&a, &loan_id), 800 * UNIT);
    assert_eq!(s.plusd.balance(&b), 1_000 * UNIT);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    assert_eq!(s.registry.unabsorbed_total(), 0);
    s.assert_invariant();
}

/// Certora's case 2: 600 staked, two loans of 500. The loan that will be
/// recovered defaults first and takes 500; the other gets the 100 left and
/// is written off. The 400 its pocket lacks is burned from the older pocket.
#[test]
fn a_write_down_beyond_its_pocket_is_taken_from_the_older_pocket() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 600 * UNIT, 1);
    let b = holder_outside_vault(&mut s, 400 * UNIT, 2);
    let recovered = draw_and_disburse(&s, 500 * UNIT);
    let written_off = draw_and_disburse(&s, 500 * UNIT);

    e.ledger().set_timestamp(YEAR);
    e.ledger().set_sequence_number(200);
    loan_call(&s, "set_default", recovered, None);
    e.ledger().set_sequence_number(201);
    loan_call(&s, "set_default", written_off, None);
    assert_eq!(s.pocket.pocket(&recovered).held, 500 * UNIT);
    assert_eq!(s.pocket.pocket(&written_off).held, 100 * UNIT);

    e.ledger().set_sequence_number(300);
    loan_call(
        &s,
        "write_down",
        written_off,
        Some((500 * UNIT as u128).into_val(&e)),
    );
    assert_eq!(s.registry.unabsorbed_total(), 0);
    assert_eq!(s.pocket.pocket(&recovered).held, 100 * UNIT);
    s.assert_invariant();

    e.ledger().set_sequence_number(301);
    s.minter.repay(
        &s.admin,
        &recovered,
        &recovery(500 * UNIT, 0),
        &0,
        &h(&e, 6),
        &0,
    );
    assert_eq!(s.pocket.claim(&a, &recovered), 100 * UNIT);
    assert_eq!(s.plusd.balance(&b), 400 * UNIT);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    assert_eq!(s.registry.unabsorbed_total(), 0);
    s.assert_invariant();
}

/// Certora M-03, case 2 in the report's order: the older loan is recovered
/// before the younger one is written off. Its pocket keeps back the 400 the
/// younger pocket lacks, the write-down burns it, and the end is the same
/// as above: `a` gets 100, nothing is unabsorbed, and PLUSD supply equals
/// the minter's assets, so `b` can still withdraw in full.
#[test]
fn a_recovery_before_the_write_down_keeps_back_what_the_younger_pocket_lacks() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 600 * UNIT, 1);
    let b = holder_outside_vault(&mut s, 400 * UNIT, 2);
    let recovered = draw_and_disburse(&s, 500 * UNIT);
    let written_off = draw_and_disburse(&s, 500 * UNIT);

    e.ledger().set_timestamp(YEAR);
    e.ledger().set_sequence_number(200);
    loan_call(&s, "set_default", recovered, None);
    e.ledger().set_sequence_number(201);
    loan_call(&s, "set_default", written_off, None);
    assert_eq!(s.pocket.exposure(&recovered), 400 * UNIT);

    e.ledger().set_sequence_number(300);
    s.minter.repay(
        &s.admin,
        &recovered,
        &recovery(500 * UNIT, 0),
        &0,
        &h(&e, 6),
        &0,
    );
    let p = s.pocket.pocket(&recovered);
    assert_eq!((p.held, p.reserved), (0, 400 * UNIT));
    assert_eq!(s.pocket.claimable(&a, &recovered), 100 * UNIT);
    s.assert_invariant();

    e.ledger().set_sequence_number(301);
    loan_call(
        &s,
        "write_down",
        written_off,
        Some((500 * UNIT as u128).into_val(&e)),
    );
    assert_eq!(s.registry.unabsorbed_total(), 0);
    assert_eq!(s.pocket.pocket(&recovered).reserved, 0);
    assert_eq!(s.pocket.claim(&a, &recovered), 100 * UNIT);
    assert_eq!(s.plusd.balance(&b), 400 * UNIT);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    s.assert_invariant();

    // Both loans closed: `settle` stops tracking them.
    for loan_id in [recovered, written_off] {
        loan_call(
            &s,
            "close_defaulted",
            loan_id,
            Some(ClosureReason::Default.into_val(&e)),
        );
        s.pocket.settle(&loan_id);
    }
    assert_eq!(s.pocket.carved_out().len(), 0);
}

/// A write-down of a younger loan charged the older pocket, then the older
/// loan is half recovered and the rest written off. The recovery refills the
/// charge before `a` is paid, so `a`'s 1_000 takes both losses (900) and the
/// PLUSD outside the vault keeps its backing.
#[test]
fn a_partial_recovery_refills_a_charge_for_another_loan_first() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let b = holder_outside_vault(&mut s, 200 * UNIT, 2);
    let older = draw_and_disburse(&s, 600 * UNIT);
    let younger = draw_and_disburse(&s, 600 * UNIT);

    e.ledger().set_timestamp(YEAR);
    e.ledger().set_sequence_number(200);
    loan_call(&s, "set_default", older, None);
    e.ledger().set_sequence_number(201);
    loan_call(&s, "set_default", younger, None);
    assert_eq!(s.pocket.pocket(&younger).held, 400 * UNIT);

    e.ledger().set_sequence_number(300);
    loan_call(
        &s,
        "write_down",
        younger,
        Some((600 * UNIT as u128).into_val(&e)),
    );
    assert_eq!(s.pocket.pocket(&older).held, 400 * UNIT);

    s.minter.repay(
        &s.admin,
        &older,
        &recovery(300 * UNIT, 0),
        &0,
        &h(&e, 6),
        &0,
    );
    loan_call(
        &s,
        "write_down",
        older,
        Some((300 * UNIT as u128).into_val(&e)),
    );
    assert_eq!(s.registry.unabsorbed_total(), 0);
    assert_eq!(s.pocket.claim(&a, &older), 100 * UNIT);
    assert_eq!(s.plusd.balance(&b), 200 * UNIT);
    s.assert_invariant();
}

/// Reversing a recovery whose kept-back principal was burned meanwhile:
/// only what is left goes back to the pocket, and PLUSD supply still
/// equals the minter's assets.
#[test]
fn reversing_a_recovery_after_its_kept_back_principal_was_burned() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 600 * UNIT, 1);
    holder_outside_vault(&mut s, 400 * UNIT, 2);
    let recovered = draw_and_disburse(&s, 500 * UNIT);
    let written_off = draw_and_disburse(&s, 500 * UNIT);

    e.ledger().set_timestamp(YEAR);
    e.ledger().set_sequence_number(200);
    loan_call(&s, "set_default", recovered, None);
    e.ledger().set_sequence_number(201);
    loan_call(&s, "set_default", written_off, None);

    e.ledger().set_sequence_number(300);
    let repayment_id = s.minter.repay(
        &s.admin,
        &recovered,
        &recovery(500 * UNIT, 10 * UNIT),
        &0,
        &h(&e, 6),
        &0,
    );
    loan_call(
        &s,
        "write_down",
        written_off,
        Some((500 * UNIT as u128).into_val(&e)),
    );
    reverse_repay(&s, recovered, repayment_id, h(&e, 7));

    let p = s.pocket.pocket(&recovered);
    assert_eq!((p.held, p.reserved, p.released_total), (100 * UNIT, 0, 0));
    assert_eq!(s.registry.outstanding(&recovered), 500 * UNIT as u128);
    assert_eq!(s.pocket.claimable(&a, &recovered), 0);
    s.assert_invariant();
    s.assert_debt_mirrors(recovered);
}

/// PLUSD (with the fees booked but not minted yet) beyond the minter's
/// assets: the losses left to the PLUSD outside the vault.
fn backing_gap(s: &Setup) -> i128 {
    let supply: i128 = s.holders.iter().map(|a| s.plusd.balance(a)).sum();
    supply + s.minter.pending_fees() - s.minter.total_assets()
}

/// What the registry and the minter counted as unabsorbed.
fn unabsorbed(s: &Setup) -> i128 {
    s.registry.unabsorbed_total() as i128 + s.minter.unabsorbed_total()
}

/// `a` stakes 150; `b` holds 50 outside the vault and `c` 20 (the bank cash
/// the expense spends). Loans of 100 default at ledgers 200 (100 held) and
/// 201 (50 held, 50 lacking). The older loan is recovered in full and the
/// younger one by 30, so 30 of the 50 the older pocket keeps back is no
/// longer needed. A 20 expense is booked: the vault is empty, so the pockets
/// take it. With `expense_first` it comes before the recoveries; otherwise
/// after them, with or without a `settle` of the older pocket just before.
/// Last, the rest of the younger loan is written off. Returns what `a`
/// claims from the older pocket and what is left unabsorbed.
fn expense_and_recoveries(expense_first: bool, settle_first: bool) -> (i128, i128) {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 150 * UNIT, 1);
    holder_outside_vault(&mut s, 50 * UNIT, 2);
    holder_outside_vault(&mut s, 20 * UNIT, 3);
    let older = draw_and_disburse(&s, 100 * UNIT);
    let younger = draw_and_disburse(&s, 100 * UNIT);

    e.ledger().set_timestamp(YEAR);
    e.ledger().set_sequence_number(200);
    loan_call(&s, "set_default", older, None);
    e.ledger().set_sequence_number(201);
    loan_call(&s, "set_default", younger, None);
    assert_eq!(s.pocket.pocket(&younger).held, 50 * UNIT);

    e.ledger().set_sequence_number(300);
    if expense_first {
        expense(&s, 20 * UNIT, 5);
    }
    let repay = |loan_id: u32, principal: i128, ref_n: u32| {
        s.minter.repay(
            &s.admin,
            &loan_id,
            &recovery(principal, 0),
            &0,
            &h(&e, ref_n),
            &0,
        );
    };
    repay(older, 100 * UNIT, 6);
    repay(younger, 30 * UNIT, 7);
    if !expense_first {
        assert_eq!(s.pocket.releasable(&older), 30 * UNIT);
        if settle_first {
            assert_eq!(s.pocket.settle(&older), 30 * UNIT);
        }
        expense(&s, 20 * UNIT, 5);
    }
    loan_call(
        &s,
        "write_down",
        younger,
        Some((70 * UNIT as u128).into_val(&e)),
    );
    s.pocket.settle(&older);
    assert_eq!(backing_gap(&s), unabsorbed(&s));
    (s.pocket.claim(&a, &older), unabsorbed(&s))
}

/// The expense settles the pockets before it charges them, so it makes no
/// difference whether anyone called `settle` first. The 80 released before
/// the expense (50 at the older loan's recovery, 30 once the younger one
/// needed less) is out of its reach, like a stake redeemed before a loss:
/// the pockets hold 50 for the younger loan's 70 when it is written off,
/// and 20 is left unabsorbed.
#[test]
fn an_expense_after_the_recoveries_does_not_depend_on_who_settled_before() {
    let settled = expense_and_recoveries(false, true);
    assert_eq!(expense_and_recoveries(false, false), settled);
    assert_eq!(settled, (80 * UNIT, 20 * UNIT));
}

/// The same expense booked before the recoveries: nothing is released yet,
/// so the stakers take both losses and nothing is left unabsorbed.
#[test]
fn an_expense_before_the_recoveries_is_taken_from_the_stakers() {
    let (claimed, unabsorbed) = expense_and_recoveries(true, false);
    assert_eq!(unabsorbed, 0);
    assert_about(claimed, 60 * UNIT);
}

// ################## FOOTPRINT: CARVED-OUT LOANS ##################
//
// A recovery reads each carved-out loan younger than it: that loan's
// outstanding in the registry, one entry (the PLUSD its pocket holds is kept
// in the pocket's own list). So do `settle`, and an expense the pockets with
// kept-back principal cover. A claim reads none of them.

/// An older loan of 100, all held, and `n` younger loans of 10 with nothing
/// held, all in default: what the older loan's full recovery, `a`'s claim on
/// it, its `settle` and a 5 expense the pockets cover use.
fn usage_with_younger_defaults(n: u32) -> [Usage; 4] {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 100 * UNIT, 1);
    holder_outside_vault(&mut s, 10 * UNIT * n as i128 + 20 * UNIT, 2);
    let older = draw_and_disburse(&s, 100 * UNIT);
    // Dozens of loans exceed the env's default budget, which every call
    // here shares. Each call is still checked against mainnet's
    // per-invocation limits, which stay enforced.
    let younger: std::vec::Vec<u32> = (0..n)
        .map(|_| {
            e.cost_estimate().budget().reset_unlimited();
            draw_and_disburse(&s, 10 * UNIT)
        })
        .collect();
    e.ledger().set_timestamp(YEAR);
    e.ledger().set_sequence_number(200);
    loan_call(&s, "set_default", older, None);
    for (i, loan_id) in younger.iter().enumerate() {
        e.ledger().set_sequence_number(201 + i as u32);
        e.cost_estimate().budget().reset_unlimited();
        loan_call(&s, "set_default", *loan_id, None);
    }

    e.ledger().set_sequence_number(1_000);
    let mut used = std::vec::Vec::new();
    let mut measure = |call: &dyn Fn()| {
        e.cost_estimate().budget().reset_unlimited();
        call();
        used.push(Usage::of_last_call(&e));
    };
    measure(&|| {
        s.minter.repay(
            &s.admin,
            &older,
            &recovery(100 * UNIT, UNIT),
            &0,
            &h(&e, 6),
            &0,
        );
    });
    measure(&|| assert!(s.pocket.claim(&a, &older) > 0));
    measure(&|| {
        s.pocket.settle(&older);
    });
    measure(&|| expense(&s, 5 * UNIT, 7));
    used.try_into().unwrap()
}

#[test]
fn a_recovery_reads_one_entry_per_younger_default_and_a_claim_none() {
    let [repay_1, claim_1, settle_1, expense_1] = usage_with_younger_defaults(1);
    let [repay_3, claim_3, settle_3, expense_3] = usage_with_younger_defaults(3);
    for (one, three) in [
        (&repay_1, &repay_3),
        (&settle_1, &settle_3),
        (&expense_1, &expense_3),
    ] {
        assert_eq!(
            (three.entries, three.written),
            (one.entries + 2, one.written),
            "{one:?} vs {three:?}"
        );
    }
    assert_eq!(
        (claim_3.entries, claim_3.written),
        (claim_1.entries, claim_1.written)
    );
}

/// Mainnet allows 100 footprint entries, read and written: a recovery with
/// 55 younger defaults open at once needs exactly 100. Each more adds one
/// (see above), so 56 would exceed the limit.
#[test]
fn a_recovery_fits_55_younger_defaults_open_at_once() {
    let [repay, ..] = usage_with_younger_defaults(55);
    assert_eq!(repay.entries + repay.written, 100, "{repay:?}");
}

/// The older of two loans of 500 is recovered first and keeps back the 400
/// the younger pocket lacks; then the younger loan is recovered too.
fn both_recovered(s: &mut Setup) -> (Address, u32, u32) {
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 600 * UNIT, 1);
    holder_outside_vault(s, 400 * UNIT, 2);
    let older = draw_and_disburse(s, 500 * UNIT);
    let younger = draw_and_disburse(s, 500 * UNIT);
    e.ledger().set_timestamp(YEAR);
    e.ledger().set_sequence_number(200);
    loan_call(s, "set_default", older, None);
    e.ledger().set_sequence_number(201);
    loan_call(s, "set_default", younger, None);
    e.ledger().set_sequence_number(300);
    s.minter.repay(
        &s.admin,
        &older,
        &recovery(500 * UNIT, 0),
        &0,
        &h(&e, 6),
        &0,
    );
    (a, older, younger)
}

/// What `a`'s claim on the older pocket uses once the younger loan is
/// recovered in full, with or without a `settle` landing first.
fn claim_usage(settled: bool) -> (Usage, i128) {
    let mut s = setup();
    let (a, older, younger) = both_recovered(&mut s);
    s.minter.repay(
        &s.admin,
        &younger,
        &recovery(500 * UNIT, 0),
        &0,
        &h(&s.env, 7),
        &0,
    );
    if settled {
        assert_eq!(s.pocket.settle(&older), 400 * UNIT);
    }
    let paid = s.pocket.claim(&a, &older);
    (Usage::of_last_call(&s.env), paid)
}

/// A claim pays only what is released, so a `settle` landing between its
/// simulation and its apply changes what it pays, not its footprint.
#[test]
fn a_claim_needs_the_same_footprint_whether_or_not_settle_ran_first() {
    let (unsettled, paid) = claim_usage(false);
    assert_eq!(paid, 100 * UNIT);
    let (settled, paid) = claim_usage(true);
    assert_eq!(paid, 500 * UNIT);
    assert_within_simulation(&unsettled, &settled);
    assert_within_simulation(&settled, &unsettled);
}

/// What a 20 expense uses once the younger loan is recovered by 300 (so the
/// older pocket keeps back 100, and 300 is free), with or without a `settle`
/// landing first. The vault is empty, so the pockets cover it.
fn expense_after_recoveries_usage(settled: bool) -> Usage {
    let mut s = setup();
    let (_, older, younger) = both_recovered(&mut s);
    s.minter.repay(
        &s.admin,
        &younger,
        &recovery(300 * UNIT, 0),
        &0,
        &h(&s.env, 7),
        &0,
    );
    if settled {
        assert_eq!(s.pocket.settle(&older), 300 * UNIT);
    }
    expense(&s, 20 * UNIT, 8);
    let used = Usage::of_last_call(&s.env);
    assert_eq!(s.pocket.pocket(&older).reserved, 90 * UNIT);
    assert_eq!(unabsorbed(&s), 0);
    used
}

/// The expense settles first; a `settle` landing between its simulation and
/// its apply only leaves it less to do.
#[test]
fn an_expense_stays_within_its_simulation_if_settle_lands_first() {
    let unsettled = expense_after_recoveries_usage(false);
    let settled = expense_after_recoveries_usage(true);
    assert_within_simulation(&unsettled, &settled);
}

/// What a recovery of `principal` of the younger loan uses (see
/// `both_recovered`), and the principal it freed: its pocket holds 100 of its
/// 500, so the first 400 repaid frees nothing.
fn younger_recovery_usage(principal: i128) -> (Usage, i128) {
    let mut s = setup();
    let (_, _, younger) = both_recovered(&mut s);
    s.minter.repay(
        &s.admin,
        &younger,
        &recovery(principal, 0),
        &0,
        &h(&s.env, 7),
        &0,
    );
    let used = Usage::of_last_call(&s.env);
    (used, 100 * UNIT - s.pocket.pocket(&younger).held)
}

/// Another repayment landing between a recovery's simulation and its apply
/// can make it free principal it did not free when simulated: the pocket
/// writes the instance either way.
#[test]
fn a_recovery_stays_within_its_simulation_whether_or_not_it_frees_principal() {
    let (frees_nothing, freed) = younger_recovery_usage(300 * UNIT);
    assert_eq!(freed, 0);
    let (frees_some, freed) = younger_recovery_usage(450 * UNIT);
    assert_eq!(freed, 50 * UNIT);
    assert_within_simulation(&frees_nothing, &frees_some);
}

/// Certora: every LP redeemed before the default, so the pocket opens with
/// no holders. The recovery is paid like a live loan's: the interest vests
/// into the vault for whoever stakes next, instead of being minted to a
/// pocket nobody can claim from.
#[test]
fn a_loan_whose_pocket_has_no_holders_is_repaid_like_a_live_loan() {
    let mut s = setup();
    let e = s.env.clone();
    let a = holder_outside_vault(&mut s, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 1_000 * UNIT);
    assert_eq!(s.vault.total_supply(), 0);

    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);
    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.supply_at_snapshot, p.held), (0, 0));
    assert!(!s.pocket.has_holders(&loan_id));
    s.assert_invariant();

    e.ledger().set_sequence_number(300);
    let repayment_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(1_000 * UNIT, 10 * UNIT),
        &0,
        &h(&e, 3),
        &0,
    );
    assert!(!s.minter.repayment(&loan_id, &repayment_id).to_pocket);
    assert_eq!(s.pocket.pocket(&loan_id).released_total, 0);
    assert_eq!(s.plusd.balance(&s.pocket.address), 0);
    assert_eq!(s.pocket.claimable(&a, &loan_id), 0);
    assert_eq!(s.minter.pending_yield(), 10 * UNIT);
    assert_eq!(s.registry.outstanding(&loan_id), 0);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);

    // A new staker gets the interest as it vests.
    let b = s.lp();
    s.wire_in(&b, 1_000 * UNIT, 4);
    e.ledger().set_timestamp(YEAR + 2 * YIELD_EPOCH);
    assert_eq!(s.minter.release_yield(), 10 * UNIT);
    assert_eq!(s.vault.total_assets(), 1_010 * UNIT);
    s.assert_invariant();
}

/// The review's M1: as above, but nobody stakes until the interest has
/// vested into the vault, which has no shares. The first staker takes it,
/// rather than the vault's virtual shares (where nobody could claim it, and
/// the inflated share price would round later deposits down to nothing).
#[test]
fn interest_vested_into_a_vault_with_no_shares_goes_to_the_next_staker() {
    let mut s = setup();
    let e = s.env.clone();
    holder_outside_vault(&mut s, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 1_000 * UNIT);
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);
    s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(1_000 * UNIT, 10 * UNIT),
        &0,
        &h(&e, 3),
        &0,
    );

    e.ledger().set_sequence_number(300);
    e.ledger().set_timestamp(YEAR + 2 * YIELD_EPOCH);
    assert_eq!(s.minter.release_yield(), 10 * UNIT);
    assert_eq!(
        (s.vault.total_supply(), s.vault.total_assets()),
        (0, 10 * UNIT)
    );

    let b = s.lp();
    s.wire_in(&b, 1_000 * UNIT, 4);
    let c = s.lp();
    s.wire_in(&c, 5 * UNIT, 5);

    // Each gets what they put in, b the stranded interest too, less at most
    // a unit of rounding.
    let worth = |lp: &Address| s.vault.preview_redeem(&s.vault.balance(lp));
    assert!((1_010 * UNIT - 1..=1_010 * UNIT).contains(&worth(&b)));
    assert!((5 * UNIT - 1..=5 * UNIT).contains(&worth(&c)));
    s.assert_invariant();
}

#[test]
fn reversing_a_recovery_for_a_pocket_with_no_holders_unbooks_the_yield() {
    let mut s = setup();
    let e = s.env.clone();
    holder_outside_vault(&mut s, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 1_000 * UNIT);
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);

    let repayment_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(200 * UNIT, 10 * UNIT),
        &0,
        &h(&e, 3),
        &0,
    );
    reverse_repay(&s, loan_id, repayment_id, h(&e, 4));

    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.pocket.pocket(&loan_id).released_total, 0);
    assert_eq!(s.registry.outstanding(&loan_id), 1_000 * UNIT as u128);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);
}

/// The review's M2: a loan defaults while no shares exist, is cured, and
/// pays interest to the vault's new stakers. When it defaults again it is
/// carved out of them: they took its income, so they take its risk, rather
/// than the write-down going to older pockets and `unabsorbed_total`.
#[test]
fn a_cured_loan_with_no_holders_is_carved_out_on_redefault() {
    let mut s = setup();
    let e = s.env.clone();
    holder_outside_vault(&mut s, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 1_000 * UNIT);

    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);
    assert!(!s.pocket.has_holders(&loan_id));
    e.ledger().set_sequence_number(210);
    loan_call(&s, "cure", loan_id, None);

    let b = s.lp();
    s.wire_in(&b, 1_000 * UNIT, 2);
    let repayment_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(0, 50 * UNIT),
        &0,
        &h(&e, 3),
        &0,
    );
    assert!(!s.minter.repayment(&loan_id, &repayment_id).to_pocket);
    assert_eq!(s.minter.pending_yield(), 50 * UNIT);

    e.ledger().set_sequence_number(300);
    loan_call(&s, "set_default", loan_id, None);
    let p = s.pocket.pocket(&loan_id);
    assert_eq!(
        (p.snapshot_ledger, p.supply_at_snapshot, p.held),
        (300, s.vault.balance(&b), 1_000 * UNIT)
    );
    // The carve-out empties the vault, so the 50 of interest still vesting
    // goes in first: `b`'s now, not a later staker's.
    assert_eq!(s.vault.total_assets(), 50 * UNIT);
    assert_eq!(s.minter.pending_yield(), 0);
    s.assert_invariant();

    e.ledger().set_sequence_number(301);
    loan_call(
        &s,
        "write_down",
        loan_id,
        Some((1_000 * UNIT as u128).into_val(&e)),
    );
    assert_eq!(s.pocket.pocket(&loan_id).burned_total, 1_000 * UNIT);
    assert_eq!(s.registry.unabsorbed_total(), 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    s.assert_invariant();
}

// ################## HELD YIELD AT A DEFAULT OR A LOSS ##################
//
// Certora's pending-yield finding: the yield the minter holds for the vault
// (booked, vesting over the next epoch) is the share holders' too. A loss
// takes it before the vault's PLUSD, and a default takes the same share of
// it as of the vault, so PLUSD outside the vault is touched only past both.

/// `a` stakes 1_000, `b` holds 1_000 outside the vault, a loan of `loan`
/// (if any) is disbursed, and 300 of income is booked on day 10: it vests
/// over epoch 1. Returns `a`, `b` and the loan.
fn staked_with_held_yield(s: &mut Setup, loan: Option<i128>) -> (Address, Address, Option<u32>) {
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let b = holder_outside_vault(s, 1_000 * UNIT, 2);
    let loan_id = loan.map(|amount| draw_and_disburse_sized(s, 2 * TRANCHE, amount));
    s.env.ledger().set_timestamp(10 * DAY);
    s.minter
        .record_income(&s.admin, &(300 * UNIT), &0, &h(&s.env, 3));
    (a, b, loan_id)
}

/// Ledger `ledger`, half way through epoch 1: 150 of the 300 has vested.
fn mid_epoch_1(s: &Setup, ledger: u32) {
    s.env.ledger().set_sequence_number(ledger);
    s.env.ledger().set_timestamp(YIELD_EPOCH + YIELD_EPOCH / 2);
}

fn expense(s: &Setup, amount: i128, ref_n: u32) {
    let e = &s.env;
    s.exec(
        &s.minter.address,
        "record_expense",
        vec![
            e,
            amount.into_val(e),
            0u64.into_val(e),
            h(e, ref_n).into_val(e),
        ],
    );
}

/// What `holder`'s shares redeem for.
fn worth(s: &Setup, holder: &Address) -> i128 {
    s.vault.preview_redeem(&s.vault.balance(holder))
}

/// `actual` is `expected`, less at most a unit of rounding.
fn assert_about(actual: i128, expected: i128) {
    assert!(
        (expected - 1..=expected).contains(&actual),
        "{actual} is not about {expected}"
    );
}

/// Certora's case 1 and a sweep over loan sizes. At the default the vault
/// holds 1_000 and the 150 vested, and 150 is still held.
#[test]
fn a_default_takes_its_share_of_the_vault_of_the_held_yield() {
    // (loan, pocket, left in the vault, still held, unabsorbed once written
    // down in full)
    for (loan, pocket, vault, held, unabsorbed) in [
        // Four fifths of the 1_150: 120 of the 150 goes in first.
        (920, 920, 350, 30, 0),
        // All of the vault: all the yield goes in first.
        (1_150, 1_150, 150, 0, 0),
        (1_200, 1_200, 100, 0, 0),
        // Beyond the vault and all its yield: only the rest is unabsorbed.
        (1_500, 1_300, 0, 0, 200),
    ] {
        let mut s = setup();
        let (a, _, loan_id) = staked_with_held_yield(&mut s, Some(loan * UNIT));
        let loan_id = loan_id.unwrap();
        mid_epoch_1(&s, 200);
        loan_call(&s, "set_default", loan_id, None);
        assert_eq!(s.pocket.pocket(&loan_id).held, pocket * UNIT, "loan {loan}");
        assert_eq!(s.vault.total_assets(), vault * UNIT, "loan {loan}");
        assert_eq!(s.minter.pending_yield(), held * UNIT, "loan {loan}");
        s.assert_invariant();

        s.env.ledger().set_sequence_number(201);
        loan_call(
            &s,
            "write_down",
            loan_id,
            Some(((loan * UNIT) as u128).into_val(&s.env)),
        );
        assert_eq!(
            s.registry.unabsorbed_total(),
            (unabsorbed * UNIT) as u128,
            "loan {loan}"
        );
        // `a` keeps what the vault and its yield held beyond the loan.
        s.env.ledger().set_timestamp(2 * YIELD_EPOCH + 1);
        s.minter.release_yield();
        assert_about(worth(&s, &a), (vault + held) * UNIT);
    }
}

/// Certora's late stake: someone releases the vested yield just before the
/// default, which then empties the vault. A stake of 1 PLUSD in the next
/// ledger used to buy nearly every share, and with them the 150 not vested.
#[test]
fn a_stake_after_a_default_takes_no_part_of_the_held_yield() {
    let mut s = setup();
    let (a, _, loan_id) = staked_with_held_yield(&mut s, Some(1_200 * UNIT));
    mid_epoch_1(&s, 200);
    s.minter.release_yield();
    loan_call(&s, "set_default", loan_id.unwrap(), None);
    assert_eq!(s.vault.total_assets(), 100 * UNIT);
    assert_eq!(s.minter.pending_yield(), 0);

    s.env.ledger().set_sequence_number(201);
    let c = s.lp();
    s.wire_in(&c, UNIT, 4);
    s.env.ledger().set_timestamp(2 * YIELD_EPOCH + 1);
    s.minter.release_yield();

    assert_about(worth(&s, &c), UNIT);
    assert_about(worth(&s, &a), 100 * UNIT);
    s.assert_invariant();
}

/// The review's case: `m` sees the default of a 1_160 loan coming, gives
/// the vault 11 just before it, and stakes 100 just after. When only a
/// default that took the whole vault released the held yield, the 11 kept
/// the vault 1 above that, and the 100 bought most of the 150 still to
/// vest. Now the default takes nearly all of the 150 too, and the 11 is
/// `a`'s.
#[test]
fn a_gift_to_the_vault_before_a_default_does_not_pay() {
    let mut s = setup();
    let (a, _, loan_id) = staked_with_held_yield(&mut s, Some(1_160 * UNIT));
    let loan_id = loan_id.unwrap();
    let m = holder_outside_vault(&mut s, 111 * UNIT, 4);
    mid_epoch_1(&s, 200);
    s.plusd.transfer(&m, &s.vault.address, &(11 * UNIT));
    loan_call(&s, "set_default", loan_id, None);
    assert_eq!(s.pocket.pocket(&loan_id).held, 1_160 * UNIT);

    s.env.ledger().set_sequence_number(201);
    s.vault.deposit(&(100 * UNIT), &m, &m, &m);
    s.env.ledger().set_timestamp(2 * YIELD_EPOCH + 1);
    s.minter.release_yield();

    // Without the gift `a` would keep 140.
    let gain = worth(&s, &m) - 111 * UNIT;
    assert!(gain < -10 * UNIT, "{gain}");
    assert!(worth(&s, &a) > 150 * UNIT);
    s.assert_invariant();
}

/// Why a default doesn't take the held yield first, as a loss does: the
/// Pocket goes to the share holders at the default, so `m` could stake just
/// before it and redeem just after at an unchanged share price, keeping a
/// Pocket claim on yield still to vest (about 90 of the 100 loan here).
/// Taking the default's share of the vault, `m`'s own 10_000 makes that
/// share small: `m` comes out about 1 ahead, in a full recovery.
#[test]
fn a_stake_just_before_a_default_gets_little_of_the_held_yield() {
    let mut s = setup();
    let (_, _, loan_id) = staked_with_held_yield(&mut s, Some(100 * UNIT));
    let loan_id = loan_id.unwrap();
    let m = holder_outside_vault(&mut s, 10_000 * UNIT, 4);
    mid_epoch_1(&s, 200);
    s.vault.deposit(&(10_000 * UNIT), &m, &m, &m);
    loan_call(&s, "set_default", loan_id, None);

    s.env.ledger().set_sequence_number(201);
    s.vault.redeem(&s.vault.balance(&m), &m, &m, &m);
    // What the Pocket would pay `m` once the loan is recovered in full.
    let pocket = s.pocket.pocket(&loan_id);
    let claim = pocket.held * s.vault.balance_at(&m, &200) / pocket.supply_at_snapshot;
    let gain = s.plusd.balance(&m) + claim - 10_000 * UNIT;
    assert!(0 < gain && gain < 2 * UNIT, "{gain}");
}

/// Certora's case 2: a 1_200 expense 3 days into epoch 1, with 30 of the
/// yield vested and 270 not. A stake in the next ledger is priced against
/// what the loss left.
#[test]
fn an_expense_that_would_empty_the_vault_takes_the_held_yield_first() {
    let mut s = setup();
    let (a, b, _) = staked_with_held_yield(&mut s, None);
    s.env.ledger().set_sequence_number(200);
    s.env.ledger().set_timestamp(YIELD_EPOCH + 3 * DAY);
    expense(&s, 1_200 * UNIT, 5);

    assert_eq!(s.vault.total_assets(), 100 * UNIT);
    assert_eq!(s.minter.pending_yield(), 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    assert_eq!(s.plusd.balance(&b), 1_000 * UNIT);
    s.assert_invariant();

    s.env.ledger().set_sequence_number(201);
    let m = s.lp();
    s.wire_in(&m, UNIT, 6);
    assert_about(worth(&s, &m), UNIT);
    assert_about(worth(&s, &a), 100 * UNIT);
}

/// A 200 expense the 270 held covers: the share price stays where the
/// vested 30 put it, and 70 is left to vest.
#[test]
fn an_expense_the_held_yield_covers_leaves_the_share_price_alone() {
    let mut s = setup();
    let (a, _, _) = staked_with_held_yield(&mut s, None);
    s.env.ledger().set_sequence_number(200);
    s.env.ledger().set_timestamp(YIELD_EPOCH + 3 * DAY);
    expense(&s, 200 * UNIT, 5);

    assert_eq!(s.vault.total_assets(), 1_030 * UNIT);
    assert_about(worth(&s, &a), 1_030 * UNIT);
    assert_eq!(s.minter.pending_yield(), 70 * UNIT);
    s.assert_invariant();

    s.env.ledger().set_timestamp(2 * YIELD_EPOCH + 1);
    s.minter.release_yield();
    assert_about(worth(&s, &a), 1_100 * UNIT);
}

#[test]
fn a_default_takes_the_held_yield_with_the_minter_paused() {
    let mut s = setup();
    let (_, _, loan_id) = staked_with_held_yield(&mut s, Some(1_200 * UNIT));
    let loan_id = loan_id.unwrap();
    mid_epoch_1(&s, 200);
    let e = s.env.clone();
    s.exec(
        &s.minter.address,
        "pause",
        vec![&e, s.admin.clone().into_val(&e)],
    );

    loan_call(&s, "set_default", loan_id, None);

    assert_eq!(s.pocket.pocket(&loan_id).held, 1_200 * UNIT);
    assert_eq!(s.vault.total_assets(), 100 * UNIT);
    assert_eq!(s.minter.pending_yield(), 0);
    s.assert_invariant();
}

// How much of the held yield a loss or a default takes can change between
// its simulation and its apply: with time, as the yield vests, or with the
// vault (here another staker, `d`, leaves in between). Either way it must
// need the same entries, bytes written and event bytes (see the minter's
// `release_early`). Each helper returns what the call used and the yield
// still held after it, to show which case ran.

/// A 265 expense at `now`, with 300 vesting over epoch 1.
fn expense_usage(now: u64) -> (Usage, i128) {
    let mut s = setup();
    staked_with_held_yield(&mut s, None);
    s.env.ledger().set_sequence_number(200);
    s.env.ledger().set_timestamp(now);
    expense(&s, 265 * UNIT, 5);
    (Usage::of_last_call(&s.env), s.minter.pending_yield())
}

/// The default of a 1_200 loan, half way through epoch 1.
fn default_usage(d_left_first: bool) -> (Usage, i128) {
    let mut s = setup();
    let (_, _, loan_id) = staked_with_held_yield(&mut s, Some(1_200 * UNIT));
    let d = s.lp();
    s.wire_in(&d, 200 * UNIT, 4);
    mid_epoch_1(&s, 200);
    if d_left_first {
        s.vault.redeem(&s.vault.balance(&d), &d, &d, &d);
    }
    s.env.ledger().set_sequence_number(201);
    loan_call(&s, "set_default", loan_id.unwrap(), None);
    (Usage::of_last_call(&s.env), s.minter.pending_yield())
}

#[test]
fn an_expense_needs_the_same_footprint_whatever_it_takes_of_the_held_yield() {
    // 3 days into epoch 1, 270 is held: the 265 takes part of it.
    let (part, held) = expense_usage(YIELD_EPOCH + 3 * DAY);
    assert_eq!(held, 5 * UNIT);
    // A day later 260 is: the 265 takes all of it.
    let (all, held) = expense_usage(YIELD_EPOCH + 4 * DAY);
    assert_eq!(held, 0);
    // Once it has all vested, none is held.
    let (none, _) = expense_usage(2 * YIELD_EPOCH + 1);
    for (simulated, applied) in [(&part, &all), (&all, &part), (&part, &none), (&none, &part)] {
        assert_within_simulation(simulated, applied);
    }
}

#[test]
fn a_default_needs_the_same_footprint_whatever_it_takes_of_the_held_yield() {
    // With `d`'s 200 the vault and the vested 150 make 1_350: the loan
    // takes part of the 150 held.
    let (part, held) = default_usage(false);
    assert!(0 < held && held < 150 * UNIT, "{held}");
    // Without, 1_150: the loan takes all of it.
    let (all, held) = default_usage(true);
    assert_eq!(held, 0);
    assert_within_simulation(&part, &all);
    assert_within_simulation(&all, &part);
}

// ################## A VAULT A LOSS OR A DEFAULT EMPTIED ##################

/// Certora's "a loss larger than the vault empties it": A staked 1,000 by
/// wire-in, then a 1,000 expense took all of it, at ledger 200, 1,000 s
/// into epoch 12. `x` and `c` hold 1 and 1,000 PLUSD outside the vault.
fn emptied_by_a_loss(s: &mut Setup) -> (Address, Address, Address) {
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let x = holder_outside_vault(s, UNIT, 2);
    let c = holder_outside_vault(s, 1_000 * UNIT, 3);
    s.env.ledger().set_sequence_number(200);
    s.env.ledger().set_timestamp(12 * YIELD_EPOCH + 1_000);
    expense(s, 1_000 * UNIT, 5);
    assert_eq!(s.vault.total_assets(), 0);
    assert!(s.vault.balance(&a) > 0);
    assert_eq!(s.minter.unabsorbed_total(), 0);
    (a, x, c)
}

#[test]
fn a_loss_that_empties_the_vault_refuses_stakes() {
    let mut s = setup();
    let (_a, x, c) = emptied_by_a_loss(&mut s);
    let impaired = Err(Ok(StakedPlusdError::VaultImpaired.into()));

    // In the loss's ledger, as in Certora's PoC; real capital too.
    assert_eq!((s.vault.max_deposit(&x), s.vault.max_mint(&x)), (0, 0));
    assert_eq!(s.vault.try_deposit(&100, &x, &x, &x), impaired);
    assert_eq!(s.vault.try_deposit(&(1_000 * UNIT), &c, &c, &c), impaired);
    assert_eq!(
        s.vault.try_mint_with_max(&1_000_000, &UNIT, &x, &x, &x),
        impaired
    );

    // A wire-in can't be staked for an LP; escrowed, it goes through, and
    // is assigned once PLUSD sent to the vault lifts it to 1% of par. The
    // vault's error reaches the minter's and the access manager's callers
    // with its number, one neither contract uses: not read as theirs.
    let through_caller = Error::from_contract_error(StakedPlusdError::VaultImpaired as u32);
    let e = s.env.clone();
    let lp = s.lp();
    let minter = s.minter.address.clone();
    assert_eq!(
        s.minter
            .try_record_wire_in(&s.admin, &lp, &UNIT, &0, &h(&e, 6)),
        Err(Ok(through_caller))
    );
    let id = s
        .minter
        .record_wire_in(&s.admin, &minter, &UNIT, &0, &h(&e, 7));
    let assign = vec![&e, id.into_val(&e), lp.into_val(&e)];
    assert_eq!(
        s.try_exec(&minter, "assign_wire_in", assign.clone()),
        Err(Ok(through_caller))
    );

    s.plusd.transfer(&c, &s.vault.address, &(10 * UNIT));
    assert_eq!(s.vault.max_deposit(&lp), i128::MAX);
    assert_eq!(s.try_exec(&minter, "assign_wire_in", assign), Ok(()));
    assert_about(worth(&s, &lp), UNIT);
    s.assert_invariant();
}

#[test]
fn income_vesting_into_an_emptied_vault_reopens_it() {
    let mut s = setup();
    let (a, x, c) = emptied_by_a_loss(&mut s);
    s.env.ledger().set_sequence_number(201);
    s.env.ledger().set_timestamp(12 * YIELD_EPOCH + 1_010);
    s.minter
        .record_income(&s.admin, &(100 * UNIT), &0, &h(&s.env, 6));

    // It vests over epoch 13: 10, 1% of the 1,000 A staked, after 3 days.
    let epoch_13 = 13 * YIELD_EPOCH;
    s.env.ledger().set_sequence_number(300);
    s.env.ledger().set_timestamp(epoch_13 + 2 * DAY);
    assert_eq!(s.vault.max_deposit(&x), 0);
    assert_eq!(
        s.vault.try_deposit(&100, &x, &x, &x),
        Err(Ok(StakedPlusdError::VaultImpaired.into()))
    );

    s.env.ledger().set_sequence_number(301);
    s.env.ledger().set_timestamp(epoch_13 + 3 * DAY + 60);
    assert_eq!(s.vault.max_deposit(&c), i128::MAX);
    let a_at_reopen = worth(&s, &a);
    s.vault.deposit(&(1_000 * UNIT), &c, &c, &c);

    s.env.ledger().set_sequence_number(400);
    s.env.ledger().set_timestamp(epoch_13 + YIELD_EPOCH);
    s.minter.release_yield();
    let a_out = s.vault.redeem(&s.vault.balance(&a), &a, &a, &a);
    let c_out = s.vault.redeem(&s.vault.balance(&c), &c, &c, &c);
    // A keeps the 10.0 that vested before C came back, and ~1% of the 90
    // after (10.89; without the guard, a dust stake in the loss's ledger
    // left it 0.99, and C's stake 0.0000001). C's 1,000 earns the rest.
    assert!(a_at_reopen >= 10 * UNIT);
    assert!((a_at_reopen..109 * UNIT / 10).contains(&a_out));
    assert_eq!(a_out + c_out, 1_100 * UNIT);
    s.assert_invariant();
}

/// M-07's path: a default carves the whole vault out.
#[test]
fn a_default_that_empties_the_vault_refuses_stakes() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let c = holder_outside_vault(&mut s, 1_000 * UNIT, 2);
    let loan_id = draw_and_disburse(&s, 1_000 * UNIT);
    e.ledger().set_sequence_number(200);
    e.ledger().set_timestamp(YEAR);
    loan_call(&s, "set_default", loan_id, None);
    assert_eq!(s.vault.total_assets(), 0);

    e.ledger().set_sequence_number(201);
    assert_eq!(s.vault.max_deposit(&c), 0);
    assert_eq!(
        s.vault.try_deposit(&100, &c, &c, &c),
        Err(Ok(StakedPlusdError::VaultImpaired.into()))
    );
    s.assert_invariant();
}
