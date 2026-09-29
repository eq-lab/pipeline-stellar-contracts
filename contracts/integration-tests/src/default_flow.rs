//! A loan's default end to end, with the real contracts: wires in, disburse,
//! `set_default` carving the loan's PLUSD out of the vault into its pocket,
//! a recovery released to the snapshot holders, a write-down burned from the
//! pocket, claims, the reversal of a recovery, and a liquidation of pledged
//! cargo booked as a recovery. After every step PLUSD
//! supply equals the minter's `total_assets`, and the capital wallet's
//! `DEBT<nnnn>` follows the loan's outstanding through the minter's syncs.

use access_manager::{AccessManager, AccessManagerClient};
use collateral_registry::{
    CargoDetails, CargoValuationMode, CollateralRegistry, CollateralRegistryClient, Control,
    ControlKind, LotKind, LotStage, PledgeLot, Unit,
};
use deal_token_factory::{asset_xdr, DealTokenFactory, DealTokenFactoryClient};
use loan_registry::{
    ClosureReason, ImmutableLoanData, LoanRegistry, LoanRegistryClient, LoanStatus,
};
use minter::{Minter, MinterClient, RateLimitConfig, RepaymentData};
use pocket::{Pocket, PocketClient};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use stellar_contract_utils::pausable::PausableError;

use soroban_sdk::{
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, MuxedAddress, String, Symbol, TryFromVal, Val, Vec,
};

const UNIT: i128 = 10_000_000;
const YEAR: u64 = 31_557_600;
const TRANCHE: u128 = 1_000 * UNIT as u128;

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
    collateral: CollateralRegistryClient<'a>,
    debt_issuer: Address,
    cargo_issuer: Address,
    capital_wallet: Address,
    holders: std::vec::Vec<Address>,
}

impl<'a> Setup<'a> {
    fn exec(&self, target: &Address, func: &str, args: Vec<Val>) -> Val {
        self.am
            .execute(target, &Symbol::new(&self.env, func), &args, &self.admin)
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

    fn wire_in(&self, lp: &Address, amount: i128, ref_n: u8) {
        self.minter.record_wire_in(
            &self.admin,
            lp,
            &amount,
            &0,
            &h(&self.env, ref_n),
            &zero(&self.env),
        );
    }

    /// PLUSD supply (the sum over every holder) must equal the minter's
    /// `total_assets`: rule 1.
    /// The capital wallet's DEBT for the loan equals its outstanding.
    fn assert_debt_mirrors(&self, loan_id: u32) {
        let debt = TokenClient::new(&self.env, &self.factory.deal(&loan_id).debt);
        assert_eq!(
            debt.balance(&self.capital_wallet) as u128,
            self.registry.outstanding(&loan_id)
        );
    }

    fn assert_invariant(&self) {
        let supply: i128 = self.holders.iter().map(|a| self.plusd.balance(a)).sum();
        assert_eq!(supply, self.minter.total_assets());
    }
}

fn h(e: &Env, n: u8) -> BytesN<32> {
    BytesN::from_array(e, &[n; 32])
}

fn zero(e: &Env) -> BytesN<32> {
    BytesN::from_array(e, &[0; 32])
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
            0u32,
        ),
    );
    let registry_addr = env.register(
        LoanRegistry,
        (
            am_addr.clone(),
            String::from_str(e, "Pipeline Loan Registry"),
            String::from_str(e, "PLLR"),
        ),
    );
    let collateral_addr =
        env.register(CollateralRegistry, (am_addr.clone(), registry_addr.clone()));
    let (debt_issuer, cargo_issuer) = (issuer(e), issuer(e));
    let factory_addr = env.register(
        DealTokenFactory,
        (
            am_addr.clone(),
            registry_addr.clone(),
            collateral_addr.clone(),
            debt_issuer.clone(),
            cargo_issuer.clone(),
        ),
    );
    let capital_wallet = Address::generate(e);
    // The minter and the pocket each need the other: deploy the minter with a
    // placeholder, then point it at the pocket.
    let minter_addr = env.register(
        Minter,
        (
            am_addr.clone(),
            vault_addr.clone(),
            registry_addr.clone(),
            treasury.clone(),
            factory_addr.clone(),
            Address::generate(e),
            usdc,
            RateLimitConfig {
                tx_limit: 1_000_000 * UNIT,
                window_limit: 10_000_000 * UNIT,
                window: 86_400,
                shift: 0,
            },
        ),
    );
    let pocket_addr = env.register(
        Pocket,
        (
            am_addr.clone(),
            vault_addr.clone(),
            registry_addr.clone(),
            minter_addr.clone(),
        ),
    );

    let s = Setup {
        plusd: TokenClient::new(e, &plusd_addr),
        vault: StakedPipelineUSDClient::new(e, &vault_addr),
        registry: LoanRegistryClient::new(e, &registry_addr),
        pocket: PocketClient::new(e, &pocket_addr),
        minter: MinterClient::new(e, &minter_addr),
        factory: DealTokenFactoryClient::new(e, &factory_addr),
        collateral: CollateralRegistryClient::new(e, &collateral_addr),
        debt_issuer,
        cargo_issuer,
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

    s.exec(&minter_addr, "set_pocket", vec![e, pocket_addr.into_val(e)]);
    for (func, arg) in [
        ("set_minter", minter_addr.into_val(e)),
        ("set_capital_wallet", capital_wallet.into_val(e)),
        ("set_staked_plusd", vault_addr.into_val(e)),
        ("set_pocket", pocket_addr.into_val(e)),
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
    let e = &s.env;
    let economics = ImmutableLoanData {
        borrower_ref: h(e, 9),
        original_facility_size: TRANCHE,
        original_senior_tranche: TRANCHE,
        original_equity_tranche: 0,
        original_offtaker_price: 2 * TRANCHE,
        senior_interest_rate: 100_000, // 10%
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
    // `new-deal`: deploy the pair, hand the admins to the factory, register.
    for (prefix, issuer) in [
        (&b"DEBT"[..], &s.debt_issuer),
        (&b"CARGO"[..], &s.cargo_issuer),
    ] {
        let sac = e
            .deployer()
            .with_stellar_asset(asset_xdr(e, prefix, issuer, loan_id))
            .deploy();
        StellarAssetClient::new(e, &sac).set_admin(&s.factory.address);
    }
    s.exec(
        &s.factory.address,
        "register_deal",
        vec![e, loan_id.into_val(e)],
    );
    s.exec(
        &s.minter.address,
        "disburse",
        vec![
            e,
            loan_id.into_val(e),
            amount.into_val(e),
            0u64.into_val(e),
            h(e, 50).into_val(e),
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
    s.exec(
        &s.minter.address,
        "reverse_repay",
        vec![
            &e,
            loan_id.into_val(&e),
            repayment_id.into_val(&e),
            h(&e, 4).into_val(&e),
        ],
    );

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
    // Vault shares are frozen for the rest of the carve-out ledger; the fee
    // stake below needs the next one.
    e.ledger().set_sequence_number(201);

    // Fees are allowed again on WatchList; interest and principal go to the pocket.
    let mut r = recovery(500 * UNIT, 40 * UNIT);
    r.mgmt_fee = 5 * UNIT as u128;
    r.offtaker_received += 5 * UNIT as u128;
    s.minter.repay(&s.admin, &loan_id, &r, &0, &h(&e, 3), &0);

    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.held, p.released_total), (0, 540 * UNIT));
    assert!(s.vault.balance(&s.treasury) > 0);
    assert_eq!(s.pocket.claim(&a, &loan_id), 540 * UNIT);
    s.assert_invariant();
}

#[test]
fn liquidated_cargo_is_a_recovery_and_default_works_with_the_vault_paused() {
    let mut s = setup();
    let e = s.env.clone();
    let a = s.lp();
    s.wire_in(&a, 1_000 * UNIT, 1);
    let loan_id = draw_and_disburse(&s, 500 * UNIT);
    let col = s.collateral.address.clone();

    // 100 MT pledged under a CMA, marked at $10/MT, 20 % haircut: $800 of
    // collateral against $500 outstanding.
    let lot_id = u32::try_from_val(
        &e,
        &s.exec(
            &col,
            "pledge",
            vec![
                &e,
                loan_id.into_val(&e),
                PledgeLot {
                    kind: LotKind::Cargo(CargoDetails {
                        commodity: String::from_str(&e, "copper concentrate"),
                        valuation_mode: CargoValuationMode::MetalConcentrate,
                    }),
                    unit: Unit::Mt,
                    quantity: 100 * UNIT,
                    location: Vec::new(&e),
                    haircut_bps: 2_000,
                }
                .into_val(&e),
            ],
        ),
    )
    .unwrap();
    s.exec(
        &col,
        "set_control",
        vec![
            &e,
            loan_id.into_val(&e),
            lot_id.into_val(&e),
            Control {
                kind: ControlKind::Cma,
                reference: String::from_str(&e, "CMA-1"),
            }
            .into_val(&e),
        ],
    );
    s.exec(
        &col,
        "revalue",
        vec![
            &e,
            loan_id.into_val(&e),
            lot_id.into_val(&e),
            (10 * UNIT).into_val(&e),
            Symbol::new(&e, "LME").into_val(&e),
            h(&e, 60).into_val(&e),
        ],
    );
    assert_eq!(s.collateral.collateral_value(&loan_id), 800 * UNIT);
    assert_eq!(s.collateral.coverage(&loan_id), 16_000);
    s.factory.sync_cargo(&loan_id);
    let cargo = TokenClient::new(&e, &s.factory.deal(&loan_id).cargo);
    assert_eq!(cargo.balance(&s.factory.address), 100 * UNIT);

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

    // Sell 60 MT; the sale proceeds come in as a recovery tagged with the sale.
    let sale_id = u32::try_from_val(
        &e,
        &s.exec(
            &col,
            "liquidate",
            vec![
                &e,
                loan_id.into_val(&e),
                lot_id.into_val(&e),
                (60 * UNIT).into_val(&e),
            ],
        ),
    )
    .unwrap();
    s.factory.sync_cargo(&loan_id);
    assert_eq!(cargo.balance(&s.factory.address), 40 * UNIT);

    let repayment_id = s.minter.repay(
        &s.admin,
        &loan_id,
        &recovery(480 * UNIT, 20 * UNIT),
        &0,
        &h(&e, 61),
        &sale_id,
    );
    assert_eq!(s.minter.repayment(&loan_id, &repayment_id).sale_id, sale_id);
    let p = s.pocket.pocket(&loan_id);
    assert_eq!((p.held, p.released_total), (20 * UNIT, 500 * UNIT));
    assert_eq!(s.registry.outstanding(&loan_id), 20 * UNIT as u128);
    s.assert_invariant();
    s.assert_debt_mirrors(loan_id);

    // The remaining 40 MT still count toward coverage of what is left.
    let lot = s.collateral.lot(&loan_id, &lot_id);
    assert_eq!((lot.quantity, lot.stage), (40 * UNIT, LotStage::Pledged));
    assert!(s.collateral.coverage(&loan_id) > 10_000);
}
