#![cfg(test)]
use access_manager::{AccessManager, AccessManagerClient};
use deposit_manager::{DepositManager, DepositManagerClient};
use ed25519_dalek::{Signer, SigningKey};
use loan_registry::{
    ImmutableLoanData, LoanRegistry, LoanRegistryClient, LocationType, LocationUpdate,
    RepaymentData, ONE, YEAR,
};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use withdrawal_queue::{WithdrawalQueue, WithdrawalQueueClient};
use yield_minter::{YieldMinter, YieldMinterClient};

use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, BytesN, Env, IntoVal, String, Symbol, TryFromVal,
};

const DEPOSIT: i128 = 10_000_000_000;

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
    loan_registry: LoanRegistryClient<'a>,
    yield_minter: YieldMinterClient<'a>,
}

/// An ed25519 signature over a request digest, as the off-chain verifier emits.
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

    // Distinct principals: every admin / verifier is its own address.
    let access_manager_admin = Address::generate(&env);
    let deposit_admin = Address::generate(&env);
    let withdrawal_admin = Address::generate(&env);
    let vault_admin = Address::generate(&env);
    let custodian = Address::generate(&env); // shared by both managers
    let executor = Address::generate(&env); // PLUSD mint / whitelist operator
    let usdc_issuer = Address::generate(&env);
    let plusd_issuer = Address::generate(&env);
    let user = Address::generate(&env);

    // A different verifier signing key per manager.
    let deposit_verifier_key = SigningKey::from_bytes(&[1u8; 32]);
    let withdrawal_verifier_key = SigningKey::from_bytes(&[2u8; 32]);
    let deposit_verifier =
        BytesN::from_array(&env, deposit_verifier_key.verifying_key().as_bytes());
    let withdrawal_verifier =
        BytesN::from_array(&env, withdrawal_verifier_key.verifying_key().as_bytes());

    // Assets as real SACs; PLUSD is whitelist-gated.
    let usdc = env
        .register_stellar_asset_contract_v2(usdc_issuer)
        .address();
    let plusd_sac = env.register_stellar_asset_contract_v2(plusd_issuer);
    let plusd = plusd_sac.address();
    plusd_sac.issuer().set_flag(IssuerFlags::RequiredFlag);
    plusd_sac.issuer().set_flag(IssuerFlags::RevocableFlag);

    let am_addr = env.register(AccessManager, (access_manager_admin.clone(),));
    let access_manager = AccessManagerClient::new(&env, &am_addr);

    let deposit_manager = DepositManagerClient::new(
        &env,
        &env.register(
            DepositManager,
            (
                deposit_admin,
                usdc.clone(),
                plusd.clone(),
                custodian.clone(),
                am_addr.clone(),
                deposit_verifier,
            ),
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
                0u32, // decimals_offset
            ),
        ),
    );

    // Hand PLUSD admin to the access-manager and gate mint + set_authorized
    // behind the `executor` role: the deposit-manager holds it (so claims can
    // mint) and so does `executor` (whitelisting + adding yield).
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

    // PLUSD-holding contracts get their "trustline" up front; the custodian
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

    // Loan registry (owned by the AM) and yield minter. The yield minter mints
    // realized loan interest as PLUSD onto the vault.
    let treasury = Address::generate(&env);
    let loan_registry = LoanRegistryClient::new(
        &env,
        &env.register(
            LoanRegistry,
            (
                am_addr.clone(),
                String::from_str(&env, "Pipeline Loan Registry"),
                String::from_str(&env, "PLLR"),
            ),
        ),
    );
    let yield_minter = YieldMinterClient::new(
        &env,
        &env.register(
            YieldMinter,
            (
                am_addr.clone(),
                s_plusd.address.clone(),
                loan_registry.address.clone(),
                treasury,
            ),
        ),
    );

    // Loan servicing (draw + record) → `servicer`, held by `executor`.
    access_manager.set_target_function_role(
        &loan_registry.address,
        &vec![
            &env,
            Symbol::new(&env, "draw_loan"),
            Symbol::new(&env, "record_payment"),
        ],
        &symbol_short!("servicer"),
        &access_manager_admin,
    );
    access_manager.grant_role(
        &symbol_short!("servicer"),
        &executor,
        &0,
        &access_manager_admin,
    );

    // The yield minter relays PLUSD `mint`, so it holds `executor`; it consumes
    // repayments directly, so register it as the registry's yield minter.
    access_manager.grant_role(
        &symbol_short!("executor"),
        &yield_minter.address,
        &0,
        &access_manager_admin,
    );
    access_manager.execute(
        &loan_registry.address,
        &Symbol::new(&env, "set_yield_minter"),
        &vec![&env, yield_minter.address.into_val(&env)],
        &access_manager_admin,
    );

    // `executor` may trigger mint_yield on the yield minter.
    access_manager.set_target_function_role(
        &yield_minter.address,
        &vec![&env, Symbol::new(&env, "mint_yield")],
        &symbol_short!("minter"),
        &access_manager_admin,
    );
    access_manager.grant_role(
        &symbol_short!("minter"),
        &executor,
        &0,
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
        loan_registry,
        yield_minter,
    }
}

impl Setup<'_> {
    fn add_yield(&self, amount: i128) {
        let env = &self.env;
        let now = env.ledger().timestamp();
        let borrower = Address::generate(env);

        let economics = ImmutableLoanData {
            original_facility_size: amount as u128,
            original_senior_tranche: amount as u128,
            original_equity_tranche: 0,
            original_offtaker_price: amount as u128,
            senior_interest_rate: ONE as u32, // 100%, ONE-scaled
            origination_date: now,
            original_maturity_date: now + YEAR as u64,
        };
        let location = LocationUpdate {
            location_type: LocationType::Vessel,
            location_identifier: String::from_str(env, "vessel"),
            tracking_url: String::from_str(env, "url"),
            updated_at: now,
        };
        let loan_id: u32 = u32::try_from_val(
            env,
            &self.access_manager.execute(
                &self.loan_registry.address,
                &Symbol::new(env, "draw_loan"),
                &vec![
                    env,
                    borrower.into_val(env),
                    String::from_str(env, "ipfs://loan").into_val(env),
                    economics.into_val(env),
                    (ONE as u32).into_val(env), // 100% initial CCR
                    location.into_val(env),
                ],
                &self.executor,
            ),
        )
        .unwrap();

        // Shift a year forward so the full 100% interest has accrued.
        env.ledger().set_timestamp(now + YEAR as u64);

        let repayment = RepaymentData {
            offtaker_received: amount as u128,
            senior_principal_repaid: 0,
            senior_interest: amount as u128,
            equity_distributed: 0,
            mgmt_fee: 0,
            perf_fee: 0,
            oet_alloc: 0,
        };
        let repayment_id: u32 = u32::try_from_val(
            env,
            &self.access_manager.execute(
                &self.loan_registry.address,
                &Symbol::new(env, "record_payment"),
                &vec![env, loan_id.into_val(env), repayment.into_val(env)],
                &self.executor,
            ),
        )
        .unwrap();

        self.yield_minter
            .mint_yield(&self.executor, &loan_id, &repayment_id);
    }
}

#[test]
#[ignore]
fn full_user_flow() {
    let s = setup();

    // User starts funded with USDC.
    s.usdc_admin.mint(&s.user, &DEPOSIT);
    assert_eq!(s.usdc_token.balance(&s.user), DEPOSIT);

    // Deposit request: USDC moves to the custodian, request is queued.
    let deposit_id = s.deposit_manager.request_deposit(&s.user, &DEPOSIT);
    assert_eq!(s.usdc_token.balance(&s.user), 0);
    assert_eq!(s.usdc_token.balance(&s.custodian), DEPOSIT);

    // User "creates a PLUSD trustline": gets whitelisted so PLUSD can be minted.
    assert!(!s.plusd_admin.authorized(&s.user));
    whitelist(&s.env, &s.access_manager, &s.plusd, &s.executor, &s.user);
    assert!(s.plusd_admin.authorized(&s.user));

    // Verifier-signed claim mints PLUSD to the user.
    let digest = s.deposit_manager.digest(&deposit_id, &s.user, &DEPOSIT);
    let sig = sign(&s.env, &s.deposit_verifier_key, &digest);
    assert_eq!(s.deposit_manager.claim_request(&deposit_id, &sig), DEPOSIT);
    assert_eq!(s.plusd_token.balance(&s.user), DEPOSIT);

    // Stake all PLUSD; an empty vault with offset 0 mints shares 1:1.
    let shares = s.s_plusd.deposit(&DEPOSIT, &s.user, &s.user, &s.user);
    assert_eq!(shares, DEPOSIT);
    assert_eq!(s.plusd_token.balance(&s.user), 0);
    assert_eq!(s.s_plusd.total_assets(), DEPOSIT);

    // Yield accrues to the vault through the loan registry + yield minter.
    let yield_amount = DEPOSIT / 2;
    s.add_yield(yield_amount);
    let bumped_assets = DEPOSIT + yield_amount;
    assert_eq!(s.s_plusd.total_assets(), bumped_assets);
    assert_eq!(s.s_plusd.total_supply(), shares);

    // Redeem half the shares. The vault's virtual offset rounds the payout down
    // a touch, so it lands just under the naive half of the bumped assets.
    let redeem_shares = shares / 2;
    let expected_assets = s.s_plusd.preview_redeem(&redeem_shares);
    let naive_half = bumped_assets / 2;
    assert!(expected_assets <= naive_half && naive_half - expected_assets <= 1);

    let assets_out = s.s_plusd.redeem(&redeem_shares, &s.user, &s.user, &s.user);
    assert_eq!(assets_out, expected_assets);
    assert_eq!(s.s_plusd.balance(&s.user), shares - redeem_shares);
    assert_eq!(s.plusd_token.balance(&s.user), assets_out);

    // Request a PLUSD -> USDC withdrawal for everything redeemed.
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

    // Verifier-signed claim returns USDC from the custodian and burns the PLUSD.
    let w_digest = s
        .withdrawal_queue
        .digest(&withdrawal_id, &s.user, &withdraw_amount);
    let w_sig = sign(&s.env, &s.withdrawal_verifier_key, &w_digest);
    assert_eq!(
        s.withdrawal_queue.claim_request(&withdrawal_id, &w_sig),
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

    // User cashed out half their appreciated stake and still holds the rest.
    assert_eq!(s.s_plusd.balance(&s.user), shares - redeem_shares);
}
