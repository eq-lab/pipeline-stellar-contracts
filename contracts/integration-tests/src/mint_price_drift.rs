//! Regressions for Certora's "While yield vests, a vault `mint` signed from
//! its simulation is refused when it is applied, and `preview_mint` and
//! `preview_deposit` quote without the yield the call releases", on the
//! harness of their proof of concept (`mint_price_drift/harness.rs`).
//!
//! `mint` prices shares after the minter releases the yield vested up to the
//! ledger it runs in. While yield vests, that price rises every second, so
//! the PLUSD amount a wallet signs from its simulation no longer matches
//! when the transaction applies. `mint_with_max` has the signer sign its own
//! `max_assets` instead, and the views price with the yield the call would
//! release, so they quote what the call does in the same ledger.
//!
//! The payer P and the operator O are classic G accounts with real ed25519
//! keys. Their calls are authorized by signed address-credential entries
//! under `env.set_auths`, so the host checks the exact invocation tree,
//! including the PLUSD `transfer` (or `transfer_from`) and its amount.
//! `mock_all_auths` is used for setup only. A transaction signed at ledger
//! `SIM_SEQ` (day 10 of a vesting epoch) applies one ledger, 5 s, later.

mod harness;
use harness::*;

use minter::YIELD_EPOCH;
use soroban_sdk::{
    auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation},
    contract, contractimpl,
    testutils::{AuthorizedFunction, Events as _},
    vec,
    xdr::{
        self, ScAddress, ScErrorCode, ScErrorType, ScVal, SorobanAuthorizationEntry,
        SorobanAuthorizedInvocation,
    },
    Address, Env, Error, IntoVal, Symbol, TryFromVal,
};
use staked_pipeline_usd::{StakedPipelineUSDClient, StakedPlusdError};

use crate::constants::{DAY, VAULT_DECIMALS_OFFSET};

const EXPIRY: u32 = 50_000;
/// Honest LP stake: 1,000,000 PLUSD.
const STAKE: i128 = 1_000_000 * UNIT;
/// Income booked in epoch 0 and vesting over epoch 1: 9,000 PLUSD on a
/// 1,000,000 PLUSD vault, 0.0034722 PLUSD per second.
const INCOME: i128 = 9_000 * UNIT;
/// PLUSD the payer holds in its wallet.
const P_PLUSD: i128 = 200_000 * UNIT;
const SIM_SEQ: u32 = 1_000;
/// Day 10 of epoch 1: a third of the epoch-0 income vested, none released.
const SIM_TS: u64 = YIELD_EPOCH + 10 * DAY;
/// Stellar mainnet closes a ledger about every 5 seconds.
const LEDGER_GAP: u64 = 5;
/// The shares 1,000 PLUSD bought at the first deposit (10^offset a unit).
const SHARES: i128 = 1_000 * UNIT * 10i128.pow(VAULT_DECIMALS_OFFSET);

/// What a `try_` call reports when a signed tree doesn't cover the call. The
/// diagnostic says `Error(Auth, InvalidAction)`, but across the call
/// boundary it is escalated to this, the code a re-entry gives too, so each
/// test that expects it pairs it with a control that differs only in the
/// signed tree.
fn refused_auth() -> Error {
    Error::from_type_and_code(ScErrorType::Context, ScErrorCode::InvalidAction)
}

fn nonce_used(e: &Env, who: &Address, n: i64) -> bool {
    let addr: ScAddress = who.into();
    let snap = e.to_ledger_snapshot();
    snap.ledger_entries.iter().any(|(k, _)| match k.as_ref() {
        xdr::LedgerKey::ContractData(d) => {
            d.contract == addr && matches!(&d.key, ScVal::LedgerKeyNonce(nk) if nk.nonce == n)
        }
        _ => false,
    })
}

struct W<'a> {
    s: Setup<'a>,
    p: Key,
    o: Key,
}

/// Ledger 100, t = 0: an honest LP wires in 1,000,000 PLUSD. Payer P (G
/// account, authorized PLUSD trustline) gets 200,000 PLUSD and approves
/// operator O (G account) for all of it. 9,000 PLUSD of income is booked at
/// t = 0, so it vests over epoch 1. Then the ledger moves to SIM_SEQ /
/// SIM_TS. Nobody has released yield since t = 0.
fn world<'a>() -> W<'a> {
    let s = setup();
    let e = s.env.clone();
    let honest = s.lp();
    let helper = s.lp();
    s.wire_in(&honest, STAKE, 1);
    let p = add_account(&e, 41);
    add_trustline(&e, &p.id, &s.plusd_issuer);
    s.set_authorized(&p.addr, true);
    s.wire_in(&helper, P_PLUSD, 2);
    let sh = s.vault.balance(&helper);
    s.vault.redeem(&sh, &p.addr, &helper, &helper);
    assert_eq!(s.plusd.balance(&p.addr), P_PLUSD);
    let o = add_account(&e, 43);
    s.plusd.approve(&p.addr, &o.addr, &P_PLUSD, &EXPIRY);
    s.minter.record_income(&s.admin, &INCOME, &0, &h(&e, 3));
    set_ledger(&s, SIM_SEQ, SIM_TS);
    W { s, p, o }
}

/// The signer's tree for `func(args)` on the vault, whose only call needing
/// the signer's authorization is the PLUSD payment of `amount` from P: OZ's
/// `deposit_internal` calls `transfer(P, vault, amount)` with P's
/// authorization, or `transfer_from(operator, P, vault, amount)` with the
/// operator's.
fn tree(
    w: &W,
    func: &str,
    args: std::vec::Vec<ScVal>,
    operator: &Address,
    amount: i128,
) -> SorobanAuthorizedInvocation {
    let (s, e, payer) = (&w.s, &w.s.env, &w.p.addr);
    let vault = s.vault.address.clone();
    let payment = if operator == payer {
        invocation(
            &s.plusd_addr,
            "transfer",
            std::vec![sc(e, payer.clone()), sc(e, vault), sc(e, amount)],
            std::vec![],
        )
    } else {
        invocation(
            &s.plusd_addr,
            "transfer_from",
            std::vec![
                sc(e, operator.clone()),
                sc(e, payer.clone()),
                sc(e, vault),
                sc(e, amount)
            ],
            std::vec![],
        )
    };
    invocation(&s.vault.address, func, args, std::vec![payment])
}

/// `mint(SHARES, P, P, operator)`, paying `amount`.
fn mint_tree(w: &W, operator: &Address, amount: i128) -> SorobanAuthorizedInvocation {
    let (e, p) = (&w.s.env, &w.p.addr);
    let args = std::vec![
        sc(e, SHARES),
        sc(e, p.clone()),
        sc(e, p.clone()),
        sc(e, operator.clone())
    ];
    tree(w, "mint", args, operator, amount)
}

/// `mint_with_max(SHARES, max, P, P, operator)`, paying `max`.
fn mint_with_max_tree(w: &W, operator: &Address, max: i128) -> SorobanAuthorizedInvocation {
    let (e, p) = (&w.s.env, &w.p.addr);
    let args = std::vec![
        sc(e, SHARES),
        sc(e, max),
        sc(e, p.clone()),
        sc(e, p.clone()),
        sc(e, operator.clone())
    ];
    tree(w, "mint_with_max", args, operator, max)
}

/// `key`'s signed entry for `mint_with_max(SHARES, max, P, P, operator)`.
fn sign_mint_with_max(
    w: &W,
    key: &Key,
    operator: &Address,
    max: i128,
    nonce: i64,
) -> SorobanAuthorizationEntry {
    sign_entry(
        &w.s.env,
        key,
        nonce,
        EXPIRY,
        mint_with_max_tree(w, operator, max),
    )
}

/// Runs `call` as one transaction carrying only `entry`.
fn signed<R>(w: &W, entry: SorobanAuthorizationEntry, call: impl FnOnce() -> R) -> R {
    w.s.env.set_auths(&[entry]);
    let r = call();
    w.s.env.mock_all_auths();
    r
}

/// The PLUSD amount in the payment `signer`'s recorded auth tree holds.
fn recorded_payment(s: &Setup, signer: &Address) -> i128 {
    let auths = s.env.auths();
    let (_, inv) = auths
        .iter()
        .find(|(a, _)| a == signer)
        .expect("signer authorized");
    assert_eq!(
        inv.sub_invocations.len(),
        1,
        "one sub-invocation: the payment"
    );
    match &inv.sub_invocations[0].function {
        AuthorizedFunction::Contract((c, f, args)) => {
            assert_eq!(*c, s.plusd_addr);
            let amount = args.get(args.len() - 1).unwrap();
            assert!(
                *f == Symbol::new(&s.env, "transfer") || *f == Symbol::new(&s.env, "transfer_from")
            );
            i128::try_from_val(&s.env, &amount).unwrap()
        }
        _ => panic!("unexpected auth function"),
    }
}

/// RPC simulation stand-in: an identical world runs `mint_with_max` at
/// SIM_SEQ in recording mode. The payment P signs is `max`, its own input.
fn simulated_payment(max: i128, by_operator: bool) -> i128 {
    let w = world();
    let operator = if by_operator { &w.o.addr } else { &w.p.addr };
    w.s.vault
        .mint_with_max(&SHARES, &max, &w.p.addr, &w.p.addr, operator);
    recorded_payment(&w.s, operator)
}

/// What a wallet does at SIM_SEQ: reads `preview_mint` and caps the cost
/// 0.1 % above it.
fn quote_and_cap(w: &W) -> (i128, i128) {
    let quote = w.s.vault.preview_mint(&SHARES);
    (quote, quote + quote / 1_000)
}

fn next_ledger(w: &W) {
    set_ledger(&w.s, SIM_SEQ + 1, SIM_TS + LEDGER_GAP);
}

/// The finding's case, kept as the reason for `mint_with_max`: `mint` signed
/// for the cost at SIM_SEQ is refused one ledger later, the cost having
/// risen with 5 s of vesting.
#[test]
fn signed_mint_is_still_refused_one_ledger_later() {
    let w = world();
    let pa = w.p.addr.clone();
    let a0 = w.s.vault.preview_mint(&SHARES);
    let entry = sign_entry(&w.s.env, &w.p, 7001, EXPIRY, mint_tree(&w, &pa, a0));

    next_ledger(&w);
    let a1 = w.s.vault.preview_mint(&SHARES);
    let r = signed(&w, entry, || w.s.vault.try_mint(&SHARES, &pa, &pa, &pa));

    assert_eq!(a1 - a0, 174, "5 s of vesting adds 174 raw units");
    assert_eq!(r, Err(Ok(refused_auth())));
    assert_eq!(w.s.plusd.balance(&pa), P_PLUSD);
    assert!(!nonce_used(&w.s.env, &pa, 7001));

    // Control: the same call in the same ledger, signed for the cost there.
    let entry = sign_entry(&w.s.env, &w.p, 7002, EXPIRY, mint_tree(&w, &pa, a1));
    let r = signed(&w, entry, || w.s.vault.try_mint(&SHARES, &pa, &pa, &pa));
    assert_eq!(r, Ok(Ok(a1)));
    assert_eq!(w.s.plusd.balance(&pa), P_PLUSD - a1);
}

#[test]
fn signed_mint_with_max_lands_one_ledger_later() {
    let w = world();
    let pa = w.p.addr.clone();
    let (a0, max) = quote_and_cap(&w);
    assert_eq!(
        a0, 10_030_000_000,
        "1,003 PLUSD at day 10 (3,000 PLUSD vested)"
    );
    assert_eq!(simulated_payment(max, false), max);
    let entry = sign_mint_with_max(&w, &w.p, &pa, max, 7101);

    next_ledger(&w);
    let a1 = w.s.vault.preview_mint(&SHARES);
    let r = signed(&w, entry, || {
        w.s.vault.try_mint_with_max(&SHARES, &max, &pa, &pa, &pa)
    });

    assert!(a1 > a0);
    assert_eq!(r, Ok(Ok(a1)));
    assert_eq!(w.s.vault.balance(&pa), SHARES);
    assert_eq!(w.s.plusd.balance(&pa), P_PLUSD - a1);
    assert!(nonce_used(&w.s.env, &pa, 7101));
}

#[test]
fn operator_mint_with_max_lands_one_ledger_later() {
    let w = world();
    let (pa, oa) = (w.p.addr.clone(), w.o.addr.clone());
    let (_, max) = quote_and_cap(&w);
    assert_eq!(simulated_payment(max, true), max);
    let entry = sign_mint_with_max(&w, &w.o, &oa, max, 7201);

    next_ledger(&w);
    let a1 = w.s.vault.preview_mint(&SHARES);
    let r = signed(&w, entry, || {
        w.s.vault.try_mint_with_max(&SHARES, &max, &pa, &pa, &oa)
    });

    assert_eq!(r, Ok(Ok(a1)));
    assert_eq!(w.s.vault.balance(&pa), SHARES);
    // O has no PLUSD trustline: it pays nothing and is paid nothing.
    assert_eq!(w.s.plusd.balance(&pa), P_PLUSD - a1);
    assert_eq!(w.s.plusd.allowance(&pa, &oa), P_PLUSD - max);
}

/// With no room above the quote, the cost one ledger later is above the
/// cap: refused by the vault, not by the host, and nothing moves.
#[test]
fn signed_mint_with_max_below_the_new_cost_is_refused() {
    let w = world();
    let pa = w.p.addr.clone();
    let a0 = w.s.vault.preview_mint(&SHARES);
    let entry = sign_mint_with_max(&w, &w.p, &pa, a0, 7301);

    next_ledger(&w);
    let r = signed(&w, entry, || {
        w.s.vault.try_mint_with_max(&SHARES, &a0, &pa, &pa, &pa)
    });

    assert_eq!(r, Err(Ok(StakedPlusdError::MaxAssetsExceeded.into())));
    assert_eq!(w.s.plusd.balance(&pa), P_PLUSD);
    assert_eq!(w.s.vault.balance(&pa), 0);
    assert!(!nonce_used(&w.s.env, &pa, 7301));
}

/// One day after the last release (300 PLUSD releasable), every view quotes
/// what its call then does.
#[test]
fn views_quote_what_the_call_does_in_the_same_ledger() {
    let w = world();
    let pa = w.p.addr.clone();
    w.s.minter.release_yield();
    set_ledger(&w.s, SIM_SEQ + 20, SIM_TS + DAY);
    let releasable = w.s.minter.releasable_yield();
    assert_eq!(releasable, INCOME / 30);
    assert_eq!(
        w.s.vault.total_assets(),
        w.s.plusd.balance(&w.s.vault.address) + releasable
    );

    let quoted = w.s.vault.preview_mint(&SHARES);
    assert_eq!(w.s.vault.mint(&SHARES, &pa, &pa, &pa), quoted);

    set_ledger(&w.s, SIM_SEQ + 40, SIM_TS + 2 * DAY);
    let quoted = w.s.vault.preview_deposit(&(1_000 * UNIT));
    assert_eq!(w.s.vault.deposit(&(1_000 * UNIT), &pa, &pa, &pa), quoted);

    set_ledger(&w.s, SIM_SEQ + 60, SIM_TS + 3 * DAY);
    let quoted = w.s.vault.preview_withdraw(&(500 * UNIT));
    assert_eq!(w.s.vault.withdraw(&(500 * UNIT), &pa, &pa, &pa), quoted);

    set_ledger(&w.s, SIM_SEQ + 80, SIM_TS + 4 * DAY);
    let shares = w.s.vault.balance(&pa);
    let quoted = w.s.vault.preview_redeem(&shares);
    assert_eq!(w.s.vault.max_withdraw(&pa), quoted);
    assert_eq!(w.s.vault.redeem(&shares, &pa, &pa, &pa), quoted);
}

/// A contract that mints for itself, paying what `preview_mint` quotes: it
/// authorizes the vault's PLUSD `transfer` for that amount, as a contract
/// must for a call it does not make itself.
#[contract]
pub struct Integrator;

#[contractimpl]
impl Integrator {
    pub fn mint_quoted(e: Env, vault: Address, plusd: Address, shares: i128) -> i128 {
        let v = StakedPipelineUSDClient::new(&e, &vault);
        let me = e.current_contract_address();
        let cost = v.preview_mint(&shares);
        e.authorize_as_current_contract(vec![
            &e,
            InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: plusd,
                    fn_name: Symbol::new(&e, "transfer"),
                    args: (me.clone(), vault.clone(), cost).into_val(&e),
                },
                sub_invocations: vec![&e],
            }),
        ]);
        v.mint(&shares, &me, &me, &me)
    }
}

/// `mint` from a contract works while yield vests: `preview_mint` in the
/// same transaction includes the yield `mint` releases first, so the
/// authorized payment matches.
#[test]
fn a_contract_mints_for_the_preview_in_one_transaction() {
    let w = world();
    let integrator = w.s.env.register(Integrator, ());
    w.s.set_authorized(&integrator, true);
    w.s.plusd.transfer(&w.p.addr, &integrator, &(2_000 * UNIT));
    next_ledger(&w);
    assert!(w.s.minter.releasable_yield() > 0);
    let cost = w.s.vault.preview_mint(&SHARES);

    w.s.env.set_auths(&[]);
    let paid = IntegratorClient::new(&w.s.env, &integrator).mint_quoted(
        &w.s.vault.address,
        &w.s.plusd_addr,
        &SHARES,
    );
    w.s.env.mock_all_auths();

    assert_eq!(paid, cost);
    assert_eq!(w.s.vault.balance(&integrator), SHARES);
    assert_eq!(w.s.plusd.balance(&integrator), 2_000 * UNIT - cost);
}

/// A call naming O as operator needs O's signature: without it, it is
/// refused and P's PLUSD stays put, though P approved O.
#[test]
fn mint_with_max_without_the_operator_s_signature_is_refused() {
    let w = world();
    let (pa, oa) = (w.p.addr.clone(), w.o.addr.clone());
    let (_, max) = quote_and_cap(&w);

    w.s.env.set_auths(&[]);
    let r = w.s.vault.try_mint_with_max(&SHARES, &max, &pa, &pa, &oa);
    w.s.env.mock_all_auths();

    assert_eq!(r, Err(Ok(refused_auth())));
    assert_eq!(w.s.plusd.balance(&pa), P_PLUSD);
    assert_eq!(w.s.plusd.allowance(&pa, &oa), P_PLUSD);

    // Control: the same call, signed by O.
    let entry = sign_mint_with_max(&w, &w.o, &oa, max, 7401);
    let r = signed(&w, entry, || {
        w.s.vault.try_mint_with_max(&SHARES, &max, &pa, &pa, &oa)
    });
    assert!(matches!(r, Ok(Ok(_))), "{r:?}");
}

/// A signature for one `max_assets` doesn't cover another.
#[test]
fn mint_with_max_signed_for_another_max_is_refused() {
    let w = world();
    let pa = w.p.addr.clone();
    let (_, max) = quote_and_cap(&w);
    let entry = sign_mint_with_max(&w, &w.p, &pa, max, 7501);

    let r = signed(&w, entry.clone(), || {
        w.s.vault
            .try_mint_with_max(&SHARES, &(max + 1), &pa, &pa, &pa)
    });
    assert_eq!(r, Err(Ok(refused_auth())));
    assert_eq!(w.s.plusd.balance(&pa), P_PLUSD);

    // Control: the same entry, for the `max_assets` it was signed for.
    let r = signed(&w, entry, || {
        w.s.vault.try_mint_with_max(&SHARES, &max, &pa, &pa, &pa)
    });
    assert!(matches!(r, Ok(Ok(_))), "{r:?}");
}

// ------------------------------------------------------------------ footprint
//
// A transaction can touch only the keys its simulation found, and its
// resource fee is set from the simulation, so a `mint_with_max` applied a
// ledger later must not need more than it did there, whatever the cost and
// the refund turn out to be.

/// What a transaction's footprint and fee cover, read off the last call.
#[derive(Debug, PartialEq)]
struct Usage {
    read_entries: u32,
    write_entries: u32,
    write_bytes: u32,
    event_bytes: u32,
    events: usize,
}

fn usage(e: &Env) -> Usage {
    let r = e.cost_estimate().resources();
    Usage {
        read_entries: r.memory_read_entries + r.disk_read_entries,
        write_entries: r.write_entries,
        write_bytes: r.write_bytes,
        event_bytes: r.contract_events_size_bytes,
        events: e.events().all().events().len(),
    }
}

/// `mint_with_max` signed by P (or by O, `by_operator`) at `sign_at`, capped
/// at `max` or else 0.1 % above the quote there, applied at `apply_at`.
/// `release_first`: someone released in the signing ledger, so nothing was
/// due at signing. Returns the apply's usage, the cap and the cost.
fn signed_mint_with_max_usage(
    by_operator: bool,
    release_first: bool,
    sign_at: (u32, u64),
    apply_at: (u32, u64),
    max: Option<i128>,
) -> (Usage, i128, i128) {
    let w = world();
    let (pa, oa) = (w.p.addr.clone(), w.o.addr.clone());
    set_ledger(&w.s, sign_at.0, sign_at.1);
    if release_first {
        w.s.minter.release_yield();
    }
    let max = max.unwrap_or_else(|| quote_and_cap(&w).1);
    let (key, operator) = if by_operator {
        (&w.o, &oa)
    } else {
        (&w.p, &pa)
    };
    let entry = sign_mint_with_max(&w, key, operator, max, 7601);
    set_ledger(&w.s, apply_at.0, apply_at.1);
    let cost = w.s.vault.preview_mint(&SHARES);

    w.s.env.set_auths(&[entry]);
    let paid = w.s.vault.mint_with_max(&SHARES, &max, &pa, &pa, operator);
    let used = usage(&w.s.env);
    w.s.env.mock_all_auths();

    assert_eq!(paid, cost);
    (used, max, cost)
}

/// A refund of 0 uses what a refund does, for a G account paying directly
/// or through an operator.
#[test]
fn a_refund_of_zero_uses_what_a_refund_does() {
    let at = (SIM_SEQ, SIM_TS);
    for by_operator in [false, true] {
        let (refund, max, cost) = signed_mint_with_max_usage(by_operator, false, at, at, None);
        assert!(max > cost);
        let (none, max, cost) = signed_mint_with_max_usage(by_operator, false, at, at, Some(cost));
        assert_eq!(max, cost);
        assert_eq!(refund, none, "by_operator: {by_operator}");
    }
}

/// Signed in a ledger someone already released in (nothing due, as the
/// simulation saw it), applied a ledger later with yield due: the apply
/// needs no more than its simulation.
#[test]
fn mint_with_max_applies_within_its_simulation() {
    let sim_at = (SIM_SEQ, SIM_TS);
    let apply_at = (SIM_SEQ + 1, SIM_TS + LEDGER_GAP);
    for by_operator in [false, true] {
        let (sim, ..) = signed_mint_with_max_usage(by_operator, true, sim_at, sim_at, None);
        let (applied, ..) = signed_mint_with_max_usage(by_operator, true, sim_at, apply_at, None);
        assert!(
            applied.read_entries <= sim.read_entries
                && applied.write_entries <= sim.write_entries
                && applied.write_bytes <= sim.write_bytes
                && applied.event_bytes <= sim.event_bytes,
            "by_operator: {by_operator}, simulated {sim:?}, applied {applied:?}"
        );
    }
}
