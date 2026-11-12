//! End-to-end happy path: deposit USDC, claim PLUSD, stake, accrue yield,
//! redeem, then withdraw back to USDC. Once each step settles, PLUSD supply
//! equals the minter's `total_assets` (custody USDC + bank cash).

use access_manager::{AccessManager, AccessManagerClient};
use deposit_manager::{
    DepositManager, DepositManagerClient, DepositManagerConfig, RateLimitConfig,
};
use ed25519_dalek::{Signer, SigningKey};
use loan_registry::LoanRegistry;
use minter::{Minter, MinterClient, RateLimitConfig as MinterRateLimitConfig, YIELD_EPOCH};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use withdrawal_queue::{WithdrawalQueue, WithdrawalQueueClient};

use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, String, Symbol,
};

use crate::constants::{DEPOSIT, MAX_DEADLINE, MIN_DEPOSIT, SHIFT, TX_LIMIT, WINDOW, WINDOW_LIMIT};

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
                0u32,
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
    // The minter holds booked yield until it is released into the vault.
    whitelist(&env, &access_manager, &plusd, &executor, &minter.address);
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
    assert_eq!(shares, DEPOSIT);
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
    let naive_half = bumped_assets / 2;
    assert!(expected_assets <= naive_half && naive_half - expected_assets <= 1);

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
