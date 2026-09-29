#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use soroban_sdk::{
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, IntoVal, MuxedAddress, String, Symbol,
};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use stellar_contract_utils::pausable::PausableError;

use super::*;

const LOAN: u32 = 3;

struct Setup<'a> {
    e: Env,
    admin: Address,
    am: AccessManagerClient<'a>,
    plusd: TokenClient<'a>,
    plusd_admin: StellarAssetClient<'a>,
    vault: StakedPipelineUSDClient<'a>,
    loan_registry: Address,
    minter: Address,
    pocket: PocketClient<'a>,
}

fn setup<'a>() -> Setup<'a> {
    let e = Env::default();
    e.mock_all_auths();

    let admin = Address::generate(&e);
    let am_addr = e.register(AccessManager, (admin.clone(),));
    let am = AccessManagerClient::new(&e, &am_addr);

    let sac = e.register_stellar_asset_contract_v2(Address::generate(&e));
    sac.issuer().set_flag(IssuerFlags::RequiredFlag);
    sac.issuer().set_flag(IssuerFlags::RevocableFlag);
    let plusd_addr = sac.address();

    let vault_addr = e.register(
        StakedPipelineUSD,
        (
            am_addr.clone(),
            String::from_str(&e, "Staked Pipeline USD"),
            String::from_str(&e, "sPLUSD"),
            plusd_addr.clone(),
            0u32,
        ),
    );
    let loan_registry = Address::generate(&e);
    let minter = Address::generate(&e);
    let pocket_addr = e.register(
        Pocket,
        (
            am_addr.clone(),
            vault_addr.clone(),
            loan_registry.clone(),
            minter.clone(),
        ),
    );
    am.execute(
        &vault_addr,
        &Symbol::new(&e, "set_reporters"),
        &vec![
            &e,
            loan_registry.into_val(&e),
            minter.into_val(&e),
            pocket_addr.into_val(&e),
        ],
        &admin,
    );

    let s = Setup {
        plusd: TokenClient::new(&e, &plusd_addr),
        plusd_admin: StellarAssetClient::new(&e, &plusd_addr),
        vault: StakedPipelineUSDClient::new(&e, &vault_addr),
        pocket: PocketClient::new(&e, &pocket_addr),
        e,
        admin,
        am,
        loan_registry,
        minter,
    };
    for who in [&s.vault.address, &s.pocket.address, &s.minter] {
        s.plusd_admin.set_authorized(who, &true);
    }
    s.e.ledger().set_sequence_number(100);
    s
}

/// A whitelisted LP who stakes `amount` (shares = assets, offset 0).
fn staker(s: &Setup, amount: i128) -> Address {
    let lp = Address::generate(&s.e);
    s.plusd_admin.set_authorized(&lp, &true);
    s.plusd_admin.mint(&lp, &amount);
    s.vault.deposit(&amount, &lp, &lp, &lp);
    lp
}

/// Defaults the loan at ledger 200: carves `amount` out of the vault.
fn default_loan(s: &Setup, amount: i128) -> i128 {
    s.e.ledger().set_sequence_number(200);
    s.vault.carve_out(&s.loan_registry, &LOAN, &amount)
}

/// What the minter's `repay` does for a carved-out loan.
fn recover(s: &Setup, principal: i128, interest: i128) -> i128 {
    if interest > 0 {
        s.plusd_admin.mint(&s.pocket.address, &interest);
    }
    s.pocket.release(&LOAN, &principal, &interest)
}

/// PLUSD the pocket must hold: Σ held + Σ (released − claimed).
fn assert_backed(s: &Setup) {
    let p = s.pocket.pocket(&LOAN);
    assert_eq!(
        s.plusd.balance(&s.pocket.address),
        p.held + p.released_total - p.claimed_total
    );
}

#[test]
fn constructor_sets_config() {
    let s = setup();
    assert_eq!(s.pocket.get_owner(), Some(s.am.address.clone()));
    assert_eq!(s.pocket.plusd(), s.plusd.address);
    let r = s.pocket.reporters();
    assert_eq!(r.staked_plusd, s.vault.address);
    assert_eq!(r.loan_registry, s.loan_registry);
    assert_eq!(r.minter, s.minter);
}

#[test]
fn default_opens_the_pocket_at_the_carve_out_ledger() {
    let s = setup();
    staker(&s, 600);
    staker(&s, 400);

    assert_eq!(default_loan(&s, 500), 500);

    let p = s.pocket.pocket(&LOAN);
    assert_eq!(p.snapshot_ledger, 200);
    assert_eq!(p.supply_at_snapshot, 1_000);
    assert_eq!(p.held, 500);
    assert_eq!(s.vault.total_assets(), 500);
    assert_backed(&s);
}

#[test]
fn recoveries_are_claimed_by_snapshot_holders_only() {
    let s = setup();
    let a = staker(&s, 600);
    let b = staker(&s, 400);
    default_loan(&s, 500);

    // After the snapshot, b's shares move to c and a new LP stakes.
    s.e.ledger().set_sequence_number(201);
    let c = Address::generate(&s.e);
    s.plusd_admin.set_authorized(&c, &true);
    s.vault.transfer(&b, MuxedAddress::from(c.clone()), &400);
    let late = staker(&s, 1_000);

    assert_eq!(recover(&s, 200, 50), 200);
    assert_backed(&s);

    assert_eq!(s.pocket.claimable(&a, &LOAN), 150);
    assert_eq!(s.pocket.claim(&a, &LOAN), 150);
    assert_eq!(s.pocket.claim(&b, &LOAN), 100);
    assert_eq!(s.pocket.claim(&c, &LOAN), 0);
    assert_eq!(s.pocket.claim(&late, &LOAN), 0);
    assert_eq!(s.plusd.balance(&a), 150);
    assert_eq!(s.plusd.balance(&b), 100);

    // A second recovery: claims pay only the increment.
    recover(&s, 100, 0);
    assert_eq!(s.pocket.claim(&a, &LOAN), 60);
    assert_eq!(s.pocket.claim(&a, &LOAN), 0);
    assert_eq!(s.pocket.claimed(&a, &LOAN), 210);
    assert_eq!(s.pocket.pocket(&LOAN).held, 200);
    assert_backed(&s);
}

#[test]
fn release_caps_principal_at_what_the_pocket_holds() {
    let s = setup();
    staker(&s, 300);
    // The vault covers only 300 of a 500 outstanding.
    assert_eq!(default_loan(&s, 500), 300);

    assert_eq!(recover(&s, 450, 10), 300);
    let p = s.pocket.pocket(&LOAN);
    assert_eq!(p.held, 0);
    assert_eq!(p.released_total, 310);
    assert_backed(&s);
}

#[test]
fn write_downs_burn_from_held_only() {
    let s = setup();
    staker(&s, 1_000);
    default_loan(&s, 500);
    recover(&s, 200, 0);

    let supply = s.plusd.balance(&s.pocket.address);
    assert_eq!(s.pocket.burn(&LOAN, &400), 300);

    let p = s.pocket.pocket(&LOAN);
    assert_eq!(p.held, 0);
    assert_eq!(p.burned_total, 300);
    assert_eq!(p.released_total, 200);
    assert_eq!(s.plusd.balance(&s.pocket.address), supply - 300);
    assert_backed(&s);
}

#[test]
fn unrelease_reverses_a_release_and_burns_the_interest() {
    let s = setup();
    staker(&s, 1_000);
    default_loan(&s, 500);
    let released = recover(&s, 200, 50);

    s.pocket.unrelease(&LOAN, &released, &50);

    let p = s.pocket.pocket(&LOAN);
    assert_eq!(p.held, 500);
    assert_eq!(p.released_total, 0);
    assert_eq!(s.plusd.balance(&s.pocket.address), 500);
    assert_backed(&s);
}

#[test]
fn unrelease_is_refused_once_claimed() {
    let s = setup();
    let a = staker(&s, 1_000);
    default_loan(&s, 500);
    recover(&s, 200, 50);
    s.pocket.claim(&a, &LOAN);

    assert_eq!(
        s.pocket.try_unrelease(&LOAN, &200, &50),
        Err(Ok(PocketError::AlreadyClaimed.into()))
    );
    assert_eq!(
        s.pocket.try_unrelease(&LOAN, &500, &0),
        Err(Ok(PocketError::ExceedsReleased.into()))
    );
}

#[test]
fn unrelease_is_refused_after_a_partial_claim_of_an_earlier_release() {
    let s = setup();
    let a = staker(&s, 500);
    let b = staker(&s, 500);
    default_loan(&s, 500);
    recover(&s, 50, 0);
    recover(&s, 50, 0);
    s.pocket.claim(&a, &LOAN);

    // Reversing the second release fits in the unclaimed total, but would
    // shrink b's entitlement to 25 while the pool b claims from is gone: b
    // would be paid out of `held`, and the write-down would then fail.
    assert_eq!(
        s.pocket.try_unrelease(&LOAN, &50, &0),
        Err(Ok(PocketError::AlreadyClaimed.into()))
    );
    assert_eq!(s.pocket.claim(&b, &LOAN), 50);
    assert_eq!(s.pocket.burn(&LOAN, &400), 400);
    assert_backed(&s);
}

#[test]
fn a_loan_has_one_pocket() {
    let s = setup();
    staker(&s, 1_000);
    default_loan(&s, 500);
    assert_eq!(
        s.vault.try_carve_out(&s.loan_registry, &LOAN, &100),
        Err(Ok(PocketError::PocketExists.into()))
    );
}

#[test]
fn calls_without_a_pocket_are_refused() {
    let s = setup();
    let lp = staker(&s, 1_000);
    let err = Err(Ok(PocketError::NoPocket.into()));
    assert_eq!(s.pocket.try_release(&LOAN, &1, &0), err);
    assert_eq!(s.pocket.try_burn(&LOAN, &1), err);
    assert_eq!(s.pocket.try_claim(&lp, &LOAN), err);
}

#[test]
fn claim_is_paused_and_requires_a_whitelisted_holder() {
    let s = setup();
    let a = staker(&s, 1_000);
    default_loan(&s, 500);
    recover(&s, 100, 0);

    s.am.execute(
        &s.pocket.address,
        &Symbol::new(&s.e, "pause"),
        &vec![&s.e, s.admin.clone().into_val(&s.e)],
        &s.admin,
    );
    assert_eq!(
        s.pocket.try_claim(&a, &LOAN),
        Err(Ok(PausableError::EnforcedPause.into()))
    );
    // Reporters keep working while paused.
    recover(&s, 100, 0);
    s.am.execute(
        &s.pocket.address,
        &Symbol::new(&s.e, "unpause"),
        &vec![&s.e, s.admin.clone().into_val(&s.e)],
        &s.admin,
    );

    s.plusd_admin.set_authorized(&a, &false);
    assert_eq!(
        s.pocket.try_claim(&a, &LOAN),
        Err(Ok(PocketError::HolderNotAuthorized.into()))
    );
    s.plusd_admin.set_authorized(&a, &true);
    assert_eq!(s.pocket.claim(&a, &LOAN), 200);
}

#[test]
fn reporter_calls_need_the_reporters_auth() {
    let s = setup();
    staker(&s, 1_000);
    default_loan(&s, 500);
    s.e.mock_auths(&[]);
    assert!(s.pocket.try_release(&LOAN, &1, &0).is_err());
    assert!(s.pocket.try_unrelease(&LOAN, &0, &0).is_err());
    assert!(s.pocket.try_burn(&LOAN, &1).is_err());
    assert!(s.pocket.try_open(&(LOAN + 1), &0, &1, &0).is_err());
}

#[test]
fn claims_do_not_overflow_with_large_share_counts() {
    let s = setup();
    // ~1e10 USD at 7dp staked, then released in full: product ~1e34+.
    let big: i128 = 10_000_000_000 * 10_000_000;
    let a = staker(&s, big);
    default_loan(&s, big);
    recover(&s, big, 0);
    assert_eq!(s.pocket.claimable(&a, &LOAN), big);
}
