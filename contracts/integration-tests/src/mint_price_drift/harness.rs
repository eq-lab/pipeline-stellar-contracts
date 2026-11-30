//! Shared harness for `mint_price_drift.rs`, from Certora's proof of concept
//! for "While yield vests, a vault `mint` signed from its simulation is
//! refused when it is applied".
//!
//! Part 1, `setup()`: real AccessManager, PLUSD SAC (AUTH_REQUIRED +
//! REVOCABLE, admin = AccessManager), sPLUSD (with the deployed decimals
//! offset), Pocket, LoanRegistry, DealTokenFactory and Minter, wired as in
//! the deployment. `mock_all_auths` is on for setup only. `Setup` keeps what
//! the scenarios use, and the PLUSD issuer, so a classic G account can get a
//! PLUSD trustline.
//!
//! Part 2, signing (`add_account`, `add_trustline`, `invocation`,
//! `sign_entry`). Entries are signed with real ed25519 keys of classic G
//! accounts over the host's signature payload (network id, nonce, expiry,
//! invocation), and `env.set_auths` makes the host enforce signature, nonce,
//! expiry and the exact invocation tree. One top-level `Env` call stands for
//! one transaction.
use access_manager::{AccessManager, AccessManagerClient};
use deal_token_factory::DealTokenFactory;
use loan_registry::LoanRegistry;
use minter::{Minter, MinterClient, RateLimitConfig};
use pocket::Pocket;
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};

use crate::constants::{DAY, VAULT_DECIMALS_OFFSET};

use soroban_sdk::{
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec,
    xdr::{
        self, AccountId, HashIdPreimage, HashIdPreimageSorobanAuthorization, Limits, PublicKey,
        ScAddress, ScBytes, ScMap, ScMapEntry, ScSymbol, ScVal, ScVec, SorobanAddressCredentials,
        SorobanAuthorizationEntry, SorobanAuthorizedFunction, SorobanAuthorizedInvocation,
        SorobanCredentials, TrustLineAsset, Uint256, WriteXdr,
    },
    Address, BytesN, Env, IntoVal, String, Symbol, TryFromVal, Val, Vec,
};

pub const UNIT: i128 = 10_000_000; // PLUSD has 7 decimals

pub struct Setup<'a> {
    pub env: Env,
    pub admin: Address,
    pub am: AccessManagerClient<'a>,
    pub plusd: TokenClient<'a>,
    pub plusd_addr: Address,
    pub vault: StakedPipelineUSDClient<'a>,
    pub minter: MinterClient<'a>,
    pub plusd_issuer: Address,
}

impl<'a> Setup<'a> {
    pub fn exec(&self, target: &Address, func: &str, args: Vec<Val>) -> Val {
        self.am
            .execute(target, &Symbol::new(&self.env, func), &args, &self.admin)
    }

    pub fn set_authorized(&self, who: &Address, ok: bool) {
        let e = &self.env;
        self.exec(
            &self.plusd_addr,
            "set_authorized",
            vec![e, who.into_val(e), ok.into_val(e)],
        );
    }

    pub fn lp(&self) -> Address {
        let lp = Address::generate(&self.env);
        self.set_authorized(&lp, true);
        lp
    }

    pub fn wire_in(&self, lp: &Address, amount: i128, ref_n: u8) {
        self.minter
            .record_wire_in(&self.admin, lp, &amount, &0, &h(&self.env, ref_n));
    }
}

pub fn h(e: &Env, n: u8) -> BytesN<32> {
    BytesN::from_array(e, &[n; 32])
}

pub fn issuer(e: &Env) -> Address {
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

pub fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    let e = &env;

    let admin = Address::generate(e);
    let treasury = Address::generate(e);
    let am_addr = env.register(AccessManager, (admin.clone(),));
    let am = AccessManagerClient::new(e, &am_addr);

    let plusd_sac = env.register_stellar_asset_contract_v2(Address::generate(e));
    let plusd_issuer = plusd_sac.issuer().address();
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
        minter: MinterClient::new(e, &minter_addr),
        plusd_issuer,
        env: env.clone(),
        admin,
        am,
        plusd_addr,
    };

    let admin_role: Symbol = s.am.admin_role();
    s.am.grant_role(&admin_role, &minter_addr, &0, &s.admin);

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
    for who in [&minter_addr, &vault_addr, &pocket_addr] {
        s.set_authorized(who, true);
    }
    s.set_authorized(&treasury, true);
    env.ledger().set_sequence_number(100);
    s
}

pub fn set_ledger(s: &Setup, seq: u32, ts: u64) {
    s.env.ledger().set_sequence_number(seq);
    s.env.ledger().set_timestamp(ts);
}

// ------------------------------------------------------------------ signing

use ed25519_dalek::{Signer, SigningKey};
use std::rc::Rc;

pub struct Key {
    pub sk: SigningKey,
    pub addr: Address,
    pub id: AccountId,
}

fn account_id(sk: &SigningKey) -> AccountId {
    AccountId(PublicKey::PublicKeyTypeEd25519(Uint256(
        *sk.verifying_key().as_bytes(),
    )))
}

pub fn issuer_id(issuer: &Address) -> AccountId {
    match ScAddress::from(issuer) {
        ScAddress::Account(id) => id,
        _ => panic!("issuer is an account"),
    }
}

/// A classic G account whose master key signs. Thresholds 1, as a fresh account.
pub fn add_account(env: &Env, seed: u8) -> Key {
    let sk = SigningKey::from_bytes(&[seed; 32]);
    let id = account_id(&sk);
    let k = Rc::new(xdr::LedgerKey::Account(xdr::LedgerKeyAccount {
        account_id: id.clone(),
    }));
    let v = Rc::new(xdr::LedgerEntry {
        data: xdr::LedgerEntryData::Account(xdr::AccountEntry {
            account_id: id.clone(),
            balance: 10_000_000_000,
            flags: 0,
            home_domain: Default::default(),
            inflation_dest: None,
            num_sub_entries: 0,
            seq_num: xdr::SequenceNumber(0),
            thresholds: xdr::Thresholds([1; 4]),
            signers: xdr::VecM::default(),
            ext: xdr::AccountEntryExt::V0,
        }),
        last_modified_ledger_seq: 0,
        ext: xdr::LedgerEntryExt::V0,
    });
    env.host().add_ledger_entry(&k, &v, None).unwrap();
    let addr = Address::try_from_val(env, &ScVal::Address(ScAddress::Account(id.clone()))).unwrap();
    Key { sk, addr, id }
}

/// An authorized trustline of `holder` for the test SAC issued by `issuer`.
pub fn add_trustline(env: &Env, holder: &AccountId, issuer: &Address) {
    let asset = TrustLineAsset::CreditAlphanum4(xdr::AlphaNum4 {
        asset_code: xdr::AssetCode4([b'a', b'a', b'a', 0]),
        issuer: issuer_id(issuer),
    });
    let k = Rc::new(xdr::LedgerKey::Trustline(xdr::LedgerKeyTrustLine {
        account_id: holder.clone(),
        asset: asset.clone(),
    }));
    let v = Rc::new(xdr::LedgerEntry {
        data: xdr::LedgerEntryData::Trustline(xdr::TrustLineEntry {
            account_id: holder.clone(),
            asset,
            balance: 0,
            limit: i64::MAX,
            flags: xdr::TrustLineFlags::AuthorizedFlag as u32,
            ext: xdr::TrustLineEntryExt::V0,
        }),
        last_modified_ledger_seq: 0,
        ext: xdr::LedgerEntryExt::V0,
    });
    env.host().add_ledger_entry(&k, &v, None).unwrap();
}

pub fn sc<T: IntoVal<Env, Val>>(env: &Env, v: T) -> ScVal {
    let val: Val = v.into_val(env);
    ScVal::try_from_val(env, &val).unwrap()
}

pub fn invocation(
    contract: &Address,
    function: &str,
    args: std::vec::Vec<ScVal>,
    subs: std::vec::Vec<SorobanAuthorizedInvocation>,
) -> SorobanAuthorizedInvocation {
    SorobanAuthorizedInvocation {
        function: SorobanAuthorizedFunction::ContractFn(xdr::InvokeContractArgs {
            contract_address: ScAddress::from(contract),
            function_name: ScSymbol(function.try_into().unwrap()),
            args: args.try_into().unwrap(),
        }),
        sub_invocations: subs.try_into().unwrap(),
    }
}

/// What a signer does off-chain: hash network id, nonce, expiry and invocation
/// (soroban-env-host 25.0.1 auth.rs:2039-2045) and sign it. Nothing about the
/// transaction, its source or its footprint goes into the hash.
pub fn sign_entry(
    env: &Env,
    key: &Key,
    nonce: i64,
    expiry: u32,
    root: SorobanAuthorizedInvocation,
) -> SorobanAuthorizationEntry {
    let preimage = HashIdPreimage::SorobanAuthorization(HashIdPreimageSorobanAuthorization {
        network_id: xdr::Hash(env.ledger().network_id().to_array()),
        nonce,
        signature_expiration_ledger: expiry,
        invocation: root.clone(),
    });
    let raw = preimage.to_xdr(Limits::none()).unwrap();
    let payload = env
        .crypto()
        .sha256(&soroban_sdk::Bytes::from_slice(env, &raw))
        .to_array();
    let sig = key.sk.sign(&payload).to_bytes();
    let entries: std::vec::Vec<ScMapEntry> = std::vec![
        ScMapEntry {
            key: ScVal::Symbol(ScSymbol("public_key".try_into().unwrap())),
            val: ScVal::Bytes(ScBytes(
                key.sk
                    .verifying_key()
                    .as_bytes()
                    .to_vec()
                    .try_into()
                    .unwrap()
            )),
        },
        ScMapEntry {
            key: ScVal::Symbol(ScSymbol("signature".try_into().unwrap())),
            val: ScVal::Bytes(ScBytes(sig.to_vec().try_into().unwrap())),
        },
    ];
    let signature = ScVal::Vec(Some(ScVec(
        std::vec![ScVal::Map(Some(ScMap(entries.try_into().unwrap())))]
            .try_into()
            .unwrap(),
    )));
    SorobanAuthorizationEntry {
        credentials: SorobanCredentials::Address(SorobanAddressCredentials {
            address: ScAddress::from(&key.addr),
            nonce,
            signature_expiration_ledger: expiry,
            signature,
        }),
        root_invocation: root,
    }
}
