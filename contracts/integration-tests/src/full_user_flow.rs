//! End-to-end happy path: deposit USDC, claim PLUSD, stake, accrue yield,
//! redeem, then withdraw back to USDC. Once each step settles, PLUSD supply
//! equals the minter's `total_assets` (custody USDC + bank cash).
//!
//! Also the vested-yield regressions: every vault entry and exit releases the
//! yield vested in the minter first, so nobody takes yield that vested before
//! they held shares. Those tests mint PLUSD directly (`Setup::stake`), so the
//! supply invariant above isn't checked there.

use access_manager::{AccessManager, AccessManagerClient};
use deposit_manager::{
    DepositManager, DepositManagerClient, DepositManagerConfig, RateLimitConfig,
};
use ed25519_dalek::{Signer, SigningKey};
use loan_registry::LoanRegistry;
use minter::{Minter, MinterClient, RateLimitConfig as MinterRateLimitConfig, YIELD_EPOCH};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use stellar_contract_utils::pausable::PausableError;
use withdrawal_queue::{WithdrawalQueue, WithdrawalQueueClient};

use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, String, Symbol,
};

use crate::constants::{
    DAY, DEPOSIT, MAX_DEADLINE, MIN_DEPOSIT, SHIFT, TX_LIMIT, VAULT_DECIMALS_OFFSET, WINDOW,
    WINDOW_LIMIT,
};

struct Setup<'a> {
    env: Env,
    custodian: Address,
    executor: Address,
    user: Address,
    plusd: Address,
    deposit_verifier_key: SigningKey,
    withdrawal_verifier_key: SigningKey,
    usdc_token: TokenClient<'a>,
    usdc_admin: StellarAssetClient<'a>,
    plusd_token: TokenClient<'a>,
    plusd_admin: StellarAssetClient<'a>,
    access_manager: AccessManagerClient<'a>,
    deposit_manager: DepositManagerClient<'a>,
    withdrawal_queue: WithdrawalQueueClient<'a>,
    s_plusd: StakedPipelineUSDClient<'a>,
    minter: MinterClient<'a>,
}

fn sign(env: &Env, key: &SigningKey, digest: &BytesN<32>) -> BytesN<64> {
    BytesN::from_array(env, &key.sign(&digest.to_array()).to_bytes())
}

/// Whitelist `who` on PLUSD by relaying `set_authorized` through the
/// access-manager, signed by an `executor`-role holder.
fn whitelist(
    env: &Env,
    access_manager: &AccessManagerClient,
    plusd: &Address,
    executor: &Address,
    who: &Address,
) {
    access_manager.execute(
        plusd,
        &Symbol::new(env, "set_authorized"),
        &vec![env, who.into_val(env), true.into_val(env)],
        executor,
    );
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();

    let access_manager_admin = Address::generate(&env);
    let withdrawal_admin = Address::generate(&env);
    let vault_admin = Address::generate(&env);
    let custodian = Address::generate(&env);
    let executor = Address::generate(&env);
    let usdc_issuer = Address::generate(&env);
    let plusd_issuer = Address::generate(&env);
    let user = Address::generate(&env);

    let deposit_verifier_key = SigningKey::from_bytes(&[1u8; 32]);
    let withdrawal_verifier_key = SigningKey::from_bytes(&[2u8; 32]);
    let deposit_verifier =
        BytesN::from_array(&env, deposit_verifier_key.verifying_key().as_bytes());
    let withdrawal_verifier =
        BytesN::from_array(&env, withdrawal_verifier_key.verifying_key().as_bytes());

    let usdc = env
        .register_stellar_asset_contract_v2(usdc_issuer)
        .address();
    let plusd_sac = env.register_stellar_asset_contract_v2(plusd_issuer);
    let plusd = plusd_sac.address();
    plusd_sac.issuer().set_flag(IssuerFlags::RequiredFlag);
    plusd_sac.issuer().set_flag(IssuerFlags::RevocableFlag);

    let am_addr = env.register(AccessManager, (access_manager_admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &am_addr);

    let deposit_manager_config = DepositManagerConfig {
        asset: usdc.clone(),
        share: plusd.clone(),
        custodian: custodian.clone(),
        verifier: deposit_verifier,
        min_deposit: MIN_DEPOSIT,
    };
    let rate_limit_config = RateLimitConfig {
        tx_limit: TX_LIMIT,
        window_limit: WINDOW_LIMIT,
        window: WINDOW,
        shift: SHIFT,
    };
    let deposit_manager = DepositManagerClient::new(
        &env,
        &env.register(
            DepositManager,
            (am_addr.clone(), deposit_manager_config, rate_limit_config),
        ),
    );

    let withdrawal_queue = WithdrawalQueueClient::new(
        &env,
        &env.register(
            WithdrawalQueue,
            (
                withdrawal_admin,
                usdc.clone(),
                plusd.clone(),
                custodian.clone(),
                withdrawal_verifier,
            ),
        ),
    );

    let s_plusd = StakedPipelineUSDClient::new(
        &env,
        &env.register(
            StakedPipelineUSD,
            (
                vault_admin,
                String::from_str(&env, "Staked Pipeline USD"),
                String::from_str(&env, "sPLUSD"),
                plusd.clone(),
                VAULT_DECIMALS_OFFSET,
            ),
        ),
    );

    // PLUSD admin goes to the access-manager; mint + set_authorized are gated
    // behind the `executor` role, held by the deposit-manager and `executor`.
    StellarAssetClient::new(&env, &plusd).set_admin(&am_addr);
    access_manager.set_target_function_role(
        &plusd,
        &vec![
            &env,
            Symbol::new(&env, "mint"),
            Symbol::new(&env, "set_authorized"),
        ],
        &symbol_short!("executor"),
        &access_manager_admin,
    );
    access_manager.grant_role(
        &symbol_short!("executor"),
        &deposit_manager.address,
        &0,
        &access_manager_admin,
    );
    access_manager.grant_role(
        &symbol_short!("executor"),
        &executor,
        &0,
        &access_manager_admin,
    );

    // PLUSD-holding contracts are whitelisted up front; the custodian
    // pre-approves the queue to pull USDC at claim time.
    whitelist(&env, &access_manager, &plusd, &executor, &s_plusd.address);
    whitelist(
        &env,
        &access_manager,
        &plusd,
        &executor,
        &withdrawal_queue.address,
    );
    TokenClient::new(&env, &usdc).approve(
        &custodian,
        &withdrawal_queue.address,
        &i128::MAX,
        &env.ledger().max_live_until_ledger(),
    );

    let treasury = Address::generate(&env);
    let loan_registry = env.register(
        LoanRegistry,
        (
            am_addr.clone(),
            String::from_str(&env, "Pipeline Loan Registry"),
            String::from_str(&env, "PLLR"),
            s_plusd.address.clone(),
            Address::generate(&env),
        ),
    );
    let minter = MinterClient::new(
        &env,
        &env.register(
            Minter,
            (
                am_addr.clone(),
                s_plusd.address.clone(),
                loan_registry.clone(),
                treasury,
                Address::generate(&env),
                Address::generate(&env),
                usdc.clone(),
                MinterRateLimitConfig {
                    tx_limit: i128::MAX / 4,
                    window_limit: i128::MAX / 2,
                    window: 86_400,
                    shift: 0,
                },
            ),
        ),
    );

    access_manager.grant_role(
        &symbol_short!("executor"),
        &minter.address,
        &0,
        &access_manager_admin,
    );
    access_manager.set_target_function_role(
        &minter.address,
        &vec![&env, Symbol::new(&env, "record_income")],
        &symbol_short!("minter"),
        &access_manager_admin,
    );
    access_manager.grant_role(
        &symbol_short!("minter"),
        &executor,
        &0,
        &access_manager_admin,
    );
    // The minter holds booked yield until it is released into the vault;
    // every vault entry and exit releases it first, through the minter.
    whitelist(&env, &access_manager, &plusd, &executor, &minter.address);
    s_plusd.set_reporters(&loan_registry, &minter.address, &Address::generate(&env));
    // The custodian's USDC counts toward the minter's `total_assets`.
    access_manager.execute(
        &minter.address,
        &Symbol::new(&env, "set_custodians"),
        &vec![&env, vec![&env, custodian.clone()].into_val(&env)],
        &access_manager_admin,
    );

    Setup {
        env: env.clone(),
        custodian,
        executor,
        user,
        plusd: plusd.clone(),
        deposit_verifier_key,
        withdrawal_verifier_key,
        usdc_token: TokenClient::new(&env, &usdc),
        usdc_admin: StellarAssetClient::new(&env, &usdc),
        plusd_token: TokenClient::new(&env, &plusd),
        plusd_admin: StellarAssetClient::new(&env, &plusd),
        access_manager,
        deposit_manager,
        withdrawal_queue,
        s_plusd,
        minter,
    }
}

impl Setup<'_> {
    /// Rule 1. Every PLUSD holder in this flow: the user, the vault, the
    /// queue, and the minter (holding the yield not released yet).
    fn assert_invariant(&self) {
        let supply: i128 = [
            &self.user,
            &self.s_plusd.address,
            &self.withdrawal_queue.address,
            &self.minter.address,
        ]
        .iter()
        .map(|who| self.plusd_token.balance(who))
        .sum();
        assert_eq!(
            supply + self.minter.pending_fees(),
            self.minter.total_assets()
        );
    }

    /// Books `amount` of PLUSD yield for the vault as bank income; the minter
    /// releases it into the vault over the next epoch.
    fn add_yield(&self, amount: i128) {
        let hash = BytesN::from_array(&self.env, &[1u8; 32]);
        self.minter.record_income(
            &self.executor,
            &amount,
            &self.env.ledger().timestamp(),
            &hash,
        );
    }

    /// Whitelists `who` on PLUSD and stakes `amount` of fresh PLUSD for it
    /// straight through the vault. Returns the shares. The PLUSD is minted
    /// outside the minter, so it breaks the supply invariant.
    fn stake(&self, who: &Address, amount: i128) -> i128 {
        whitelist(
            &self.env,
            &self.access_manager,
            &self.plusd,
            &self.executor,
            who,
        );
        self.plusd_admin.mint(who, &amount);
        self.s_plusd.deposit(&amount, who, who, who)
    }
}

/// `actual` is `expected` rounded down by at most one unit (the vault's
/// virtual offset rounds payouts down).
fn assert_rounded_down(actual: i128, expected: i128) {
    assert!(
        (0..=1).contains(&(expected - actual)),
        "{actual} is not {expected} rounded down"
    );
}

#[test]
fn full_user_flow() {
    let s = setup();

    s.usdc_admin.mint(&s.user, &DEPOSIT);
    assert_eq!(s.usdc_token.balance(&s.user), DEPOSIT);

    let deposit_id = s.deposit_manager.request_deposit(&s.user, &DEPOSIT);
    assert_eq!(s.usdc_token.balance(&s.user), 0);
    assert_eq!(s.usdc_token.balance(&s.custodian), DEPOSIT);

    assert!(!s.plusd_admin.authorized(&s.user));
    whitelist(&s.env, &s.access_manager, &s.plusd, &s.executor, &s.user);
    assert!(s.plusd_admin.authorized(&s.user));

    let digest = s
        .deposit_manager
        .digest(&deposit_id, &s.user, &DEPOSIT, &MAX_DEADLINE);
    let sig = sign(&s.env, &s.deposit_verifier_key, &digest);
    assert_eq!(
        s.deposit_manager
            .claim_request(&deposit_id, &sig, &MAX_DEADLINE),
        DEPOSIT
    );
    assert_eq!(s.plusd_token.balance(&s.user), DEPOSIT);
    s.assert_invariant();

    let shares = s.s_plusd.deposit(&DEPOSIT, &s.user, &s.user, &s.user);
    // The first deposit: 10^offset shares per PLUSD unit.
    assert_eq!(shares, DEPOSIT * 10i128.pow(VAULT_DECIMALS_OFFSET));
    assert_eq!(s.plusd_token.balance(&s.user), 0);
    assert_eq!(s.s_plusd.total_assets(), DEPOSIT);

    let yield_amount = DEPOSIT / 2;
    s.add_yield(yield_amount);
    assert_eq!(s.s_plusd.total_assets(), DEPOSIT);
    s.assert_invariant();

    // Two epochs on, all of it has vested into the vault.
    s.env
        .ledger()
        .set_timestamp(s.env.ledger().timestamp() + 2 * YIELD_EPOCH);
    assert_eq!(s.minter.release_yield(), yield_amount);
    let bumped_assets = DEPOSIT + yield_amount;
    assert_eq!(s.s_plusd.total_assets(), bumped_assets);
    assert_eq!(s.s_plusd.total_supply(), shares);
    s.assert_invariant();

    // The vault's virtual offset rounds the payout down a touch, so it lands
    // just under the naive half of the bumped assets.
    let redeem_shares = shares / 2;
    let expected_assets = s.s_plusd.preview_redeem(&redeem_shares);
    assert_rounded_down(expected_assets, bumped_assets / 2);

    let assets_out = s.s_plusd.redeem(&redeem_shares, &s.user, &s.user, &s.user);
    assert_eq!(assets_out, expected_assets);
    assert_eq!(s.s_plusd.balance(&s.user), shares - redeem_shares);
    assert_eq!(s.plusd_token.balance(&s.user), assets_out);

    let withdraw_amount = s.plusd_token.balance(&s.user);
    let (withdrawal_id, queued) = s
        .withdrawal_queue
        .request_withdrawal(&s.user, &withdraw_amount);
    assert_eq!(queued, withdraw_amount);
    assert_eq!(s.plusd_token.balance(&s.user), 0);
    assert_eq!(
        s.plusd_token.balance(&s.withdrawal_queue.address),
        withdraw_amount
    );
    s.assert_invariant();

    let w_digest =
        s.withdrawal_queue
            .digest(&withdrawal_id, &s.user, &withdraw_amount, &MAX_DEADLINE);
    let w_sig = sign(&s.env, &s.withdrawal_verifier_key, &w_digest);
    assert_eq!(
        s.withdrawal_queue
            .claim_request(&withdrawal_id, &w_sig, &MAX_DEADLINE),
        withdraw_amount
    );

    assert_eq!(s.usdc_token.balance(&s.user), withdraw_amount);
    assert_eq!(
        s.usdc_token.balance(&s.custodian),
        DEPOSIT - withdraw_amount
    );
    assert_eq!(s.plusd_token.balance(&s.withdrawal_queue.address), 0);
    assert!(
        s.withdrawal_queue
            .withdrawal_request(&withdrawal_id)
            .claimed
    );
    assert_eq!(s.s_plusd.balance(&s.user), shares - redeem_shares);
    s.assert_invariant();
}

// ################## VESTED YIELD ##################

/// The audit scenario: an LP enters while yield has vested in the minter but
/// is not released, calls `release_yield`, and exits. The entry released
/// first, so the LP takes none of it.
#[test]
fn deposit_release_redeem_takes_no_vested_yield() {
    let s = setup();
    let holder = s.user.clone();
    let lp = Address::generate(&s.env);
    s.stake(&holder, DEPOSIT);

    // Booked in epoch 0; by day 20 of epoch 1, two thirds of it has vested.
    let booked = DEPOSIT * 9 / 1_000;
    s.add_yield(booked);
    s.env.ledger().set_timestamp(YIELD_EPOCH + 20 * DAY);
    let vested = booked * 2 / 3;
    assert_eq!(s.minter.releasable_yield(), vested);

    let shares = s.stake(&lp, DEPOSIT);
    assert_eq!(s.minter.releasable_yield(), 0);
    assert_eq!(s.s_plusd.total_assets(), 2 * DEPOSIT + vested);
    assert_eq!(s.minter.release_yield(), 0);
    let out = s.s_plusd.redeem(&shares, &lp, &lp, &lp);

    assert_rounded_down(out, DEPOSIT);
    let holder_value = s.s_plusd.convert_to_assets(&s.s_plusd.balance(&holder));
    assert_rounded_down(holder_value, DEPOSIT + vested);
}

/// A holder who exits without calling `release_yield` gets their part of
/// the vested yield all the same.
#[test]
fn exit_without_a_release_still_gets_the_vested_yield() {
    let s = setup();
    let leaver = s.user.clone();
    let shares = s.stake(&leaver, DEPOSIT);
    s.stake(&Address::generate(&s.env), DEPOSIT);

    let booked = DEPOSIT * 9 / 1_000;
    s.add_yield(booked);
    s.env.ledger().set_timestamp(YIELD_EPOCH + 29 * DAY);
    let vested = booked * 29 / 30;

    let out = s.s_plusd.redeem(&shares, &leaver, &leaver, &leaver);

    assert_rounded_down(out, DEPOSIT + vested / 2);
}

/// While the minter is paused the vested yield can't be released, so the
/// vault refuses to price shares until it is unpaused.
#[test]
fn vault_entries_and_exits_wait_for_a_paused_minter() {
    let s = setup();
    let shares = s.stake(&s.user, DEPOSIT);
    let lp = Address::generate(&s.env);
    whitelist(&s.env, &s.access_manager, &s.plusd, &s.executor, &lp);
    s.plusd_admin.mint(&lp, &DEPOSIT);

    s.minter.pause(&s.executor);
    let paused = Some(Ok(PausableError::EnforcedPause.into()));
    assert_eq!(
        s.s_plusd
            .try_redeem(&shares, &s.user, &s.user, &s.user)
            .err(),
        paused
    );
    assert_eq!(s.s_plusd.try_deposit(&DEPOSIT, &lp, &lp, &lp).err(), paused);

    s.minter.unpause(&s.executor);
    assert_eq!(
        s.s_plusd.redeem(&shares, &s.user, &s.user, &s.user),
        DEPOSIT
    );
}

// ################## RELEASE: SIMULATED VS APPLIED ##################
//
// A vault call must need no more storage entries or event bytes when it
// applies than its simulation found, whether or not yield is due by then
// (see `Minter::release` for why). Each test runs the same redeem twice from
// the same start, once as simulated and once as applied later, and compares
// what the host recorded for each (`Usage`): counts, not keys, which is all
// the test env exposes.

/// The ledger of the release, when a test has one, and of the first run.
const RELEASE_LEDGER: u32 = 100;

/// What the host recorded for one call: the entries in its footprint, those
/// it wrote (a write of an unchanged value counts), the bytes it wrote, and
/// its event bytes.
#[derive(Debug)]
pub(crate) struct Usage {
    pub(crate) entries: u32,
    pub(crate) written: u32,
    write_bytes: u32,
    event_bytes: u32,
}

impl Usage {
    /// What the last call made through `env` used.
    pub(crate) fn of_last_call(env: &Env) -> Self {
        let used = env.cost_estimate().resources();
        Usage {
            entries: used.memory_read_entries + used.disk_read_entries,
            written: used.write_entries,
            write_bytes: used.write_bytes,
            event_bytes: used.contract_events_size_bytes,
        }
    }
}

/// What an LP's redeem of half its shares uses at ledger `seq` and time
/// `now`, with `DEPOSIT / 100` of yield booked at time 0 (epoch 0, so it
/// vests over epoch 1). With `release_at`, someone calls `release_yield`
/// first, at `RELEASE_LEDGER` and that time.
fn redeem_usage(release_at: Option<u64>, seq: u32, now: u64) -> Usage {
    let s = setup();
    let lp = s.user.clone();
    let shares = s.stake(&lp, DEPOSIT);
    s.add_yield(DEPOSIT / 100);
    if let Some(at) = release_at {
        s.env.ledger().set_sequence_number(RELEASE_LEDGER);
        s.env.ledger().set_timestamp(at);
        s.minter.release_yield();
    }
    s.env.ledger().set_sequence_number(seq);
    s.env.ledger().set_timestamp(now);
    s.s_plusd.redeem(&(shares / 2), &lp, &lp, &lp);
    Usage::of_last_call(&s.env)
}

pub(crate) fn assert_within_simulation(simulated: &Usage, applied: &Usage) {
    assert!(
        applied.entries <= simulated.entries
            && applied.written <= simulated.written
            && applied.write_bytes <= simulated.write_bytes
            && applied.event_bytes <= simulated.event_bytes,
        "applied {applied:?} exceeds the simulated {simulated:?}"
    );
}

/// Simulated in a later ledger than the last release: yield is due both at
/// the simulation and at the apply.
#[test]
fn a_redeem_simulated_after_the_last_release_ledger_stays_within_its_simulation() {
    let t = YIELD_EPOCH + 10 * DAY;
    let simulated = redeem_usage(Some(t), RELEASE_LEDGER + 1, t + 5);
    let applied = redeem_usage(Some(t), RELEASE_LEDGER + 2, t + 10);
    assert_within_simulation(&simulated, &applied);
}

/// Someone released in the simulation ledger: `release_yield` (callable by
/// anyone), or any vault entry or exit. At that ledger's close time nothing
/// is due, a ledger later some is.
#[test]
fn a_release_in_the_simulation_ledger_keeps_a_redeem_within_its_simulation() {
    let t = YIELD_EPOCH + 10 * DAY;
    let simulated = redeem_usage(Some(t), RELEASE_LEDGER, t);
    let applied = redeem_usage(Some(t), RELEASE_LEDGER + 1, t + 5);
    assert_within_simulation(&simulated, &applied);
}

/// Nothing vests in epoch 0, so nothing is due to a redeem simulated just
/// before its end. Applied just after, the yield booked in epoch 0 starts
/// vesting.
#[test]
fn an_epoch_boundary_after_the_simulation_keeps_a_redeem_within_its_simulation() {
    let simulated = redeem_usage(None, RELEASE_LEDGER, YIELD_EPOCH - 3);
    let applied = redeem_usage(None, RELEASE_LEDGER + 1, YIELD_EPOCH + 2);
    assert_within_simulation(&simulated, &applied);
}
