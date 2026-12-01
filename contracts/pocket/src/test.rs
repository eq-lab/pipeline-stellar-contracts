#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, IntoVal, MuxedAddress, String, Symbol,
};
use staked_pipeline_usd::{StakedPipelineUSD, StakedPipelineUSDClient};
use stellar_contract_utils::pausable::PausableError;

use super::*;

const LOAN: u32 = 3;
/// sPLUSD's decimals offset here: 0, so a share is worth one PLUSD unit and
/// the claim maths reads in PLUSD.
const VAULT_DECIMALS_OFFSET: u32 = 0;

/// The minter as the vault sees it: every vault entry and exit, and every
/// carve-out, asks it to release the yield it holds, and every vault view
/// what it would release. Here there is none.
#[contract]
pub struct MockMinter;

#[contractimpl]
impl MockMinter {
    pub fn release_yield() -> i128 {
        0
    }

    pub fn release_for_carve_out(_caller: Address, _amount: i128) -> i128 {
        0
    }

    pub fn releasable_yield() -> i128 {
        0
    }
}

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
            VAULT_DECIMALS_OFFSET,
        ),
    );
    let loan_registry = Address::generate(&e);
    let minter = e.register(MockMinter, ());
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
    assert_eq!(s.pocket.burn(&LOAN, &400), (300, 0));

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
    assert_eq!(s.pocket.burn(&LOAN, &400), (400, 0));
    assert_backed(&s);
}

#[test]
fn a_pocket_opened_with_no_shares_has_no_holders() {
    // Certora: every LP redeemed before the default. The pocket opens empty
    // and refuses releases, which nobody could claim: the minter repays the
    // loan like a live one instead.
    let s = setup();
    let lp = staker(&s, 1_000);
    s.vault.redeem(&1_000, &lp, &lp, &lp);
    assert_eq!(default_loan(&s, 1_000), 0);

    let p = s.pocket.pocket(&LOAN);
    assert_eq!((p.supply_at_snapshot, p.held), (0, 0));
    assert!(!s.pocket.has_holders(&LOAN));
    assert_eq!(
        s.pocket.try_release(&LOAN, &1_000, &100),
        Err(Ok(PocketError::NoHolders.into()))
    );
    assert_eq!(
        s.pocket.try_release(&LOAN, &1_000, &0),
        Err(Ok(PocketError::NoHolders.into()))
    );
    // It still takes part in write-downs, covered by nothing here.
    assert_eq!(s.pocket.burn(&LOAN, &1_000), (0, 0));
    assert_backed(&s);
}

#[test]
fn a_pocket_with_no_shares_cannot_be_given_plusd() {
    let s = setup();
    assert_eq!(
        s.pocket.try_open(&LOAN, &1, &200, &0),
        Err(Ok(PocketError::NoHolders.into()))
    );
    s.pocket.open(&LOAN, &0, &200, &0);
    assert!(!s.pocket.has_holders(&LOAN));
}

#[test]
fn a_redefault_replaces_a_pocket_with_no_holders() {
    let s = setup();
    let lp = staker(&s, 1_000);
    s.vault.redeem(&1_000, &lp, &lp, &lp);
    assert_eq!(default_at(&s, LOAN, 1_000, 200), 0);

    // Cured, a new LP stakes, and the loan defaults again: carved out of
    // the new LP, who now takes its risk.
    s.e.ledger().set_sequence_number(201);
    let b = staker(&s, 1_000);
    assert_eq!(default_at(&s, LOAN, 1_000, 300), 1_000);

    let p = s.pocket.pocket(&LOAN);
    assert_eq!(
        (p.snapshot_ledger, p.supply_at_snapshot, p.held),
        (300, 1_000, 1_000)
    );
    assert!(s.pocket.has_holders(&LOAN));
    assert_eq!(s.pocket.holding(), vec![&s.e, LOAN]);
    assert_eq!(recover(&s, 1_000, 10), 1_000);
    assert_eq!(s.pocket.claim(&b, &LOAN), 1_010);
    assert_backed(&s);
}

#[test]
fn a_pocket_with_shares_has_holders() {
    let s = setup();
    staker(&s, 1_000);
    default_loan(&s, 500);
    assert!(s.pocket.has_holders(&LOAN));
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
    assert_eq!(
        s.pocket.try_burn(&LOAN, &1),
        Err(Ok(PocketError::NoPocket.into()))
    );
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
    assert!(s.pocket.try_cover(&1).is_err());
    assert!(s.pocket.try_open(&(LOAN + 1), &0, &1, &0).is_err());
}

// ################## COVER ##################

/// Defaults `loan` at `ledger`: carves `amount` out of the vault.
fn default_at(s: &Setup, loan: u32, amount: i128, ledger: u32) -> i128 {
    s.e.ledger().set_sequence_number(ledger);
    s.vault.carve_out(&s.loan_registry, &loan, &amount)
}

/// [`assert_backed`] over several pockets.
fn assert_all_backed(s: &Setup, loans: &[u32]) {
    let owed: i128 = loans
        .iter()
        .map(|l| {
            let p = s.pocket.pocket(l);
            p.held + p.released_total - p.claimed_total
        })
        .sum();
    assert_eq!(s.plusd.balance(&s.pocket.address), owed);
}

#[test]
fn a_loss_the_vault_cannot_take_is_burned_from_the_pockets() {
    // The report's case 1: the carve-out empties the vault, then a 200 loss
    // is booked, then the loan is recovered in full.
    let s = setup();
    staker(&s, 1_000);
    assert_eq!(default_loan(&s, 1_000), 1_000);
    assert_eq!(s.vault.total_assets(), 0);

    assert_eq!(s.pocket.cover(&200), 200);
    let p = s.pocket.pocket(&LOAN);
    assert_eq!((p.held, p.burned_total), (800, 200));
    assert_backed(&s);

    // The stakers get back what is left of their capital, not all of it.
    assert_eq!(recover(&s, 1_000, 0), 800);
    assert_backed(&s);
}

#[test]
fn cover_is_pro_rata_and_burns_exactly_what_it_reports() {
    let s = setup();
    staker(&s, 400);
    default_at(&s, 3, 300, 200);
    default_at(&s, 4, 100, 201);

    // 101 over 300 / 100: 75.75 / 25.25, rounded so the total is exact.
    assert_eq!(s.pocket.cover(&101), 101);
    assert_eq!(s.pocket.pocket(&3).held, 225);
    assert_eq!(s.pocket.pocket(&4).held, 74);
    assert_all_backed(&s, &[3, 4]);

    // More than they hold: everything, and no more.
    assert_eq!(s.pocket.cover(&1_000), 299);
    assert_eq!(s.pocket.pocket(&3).held, 0);
    assert_eq!(s.pocket.pocket(&4).held, 0);
    assert_eq!(s.pocket.holding().len(), 0);
    assert_eq!(s.pocket.cover(&1), 0);
    assert_all_backed(&s, &[3, 4]);
}

#[test]
fn a_write_down_beyond_its_pocket_is_burned_from_older_pockets() {
    // The report's case 2: 600 staked, two loans of 500. Loan 3 defaults
    // first and takes 500; loan 4 gets the 100 left. Loan 4 is written off.
    let s = setup();
    staker(&s, 600);
    assert_eq!(default_at(&s, 3, 500, 200), 500);
    assert_eq!(default_at(&s, 4, 500, 201), 100);

    s.e.ledger().set_sequence_number(300);
    assert_eq!(s.pocket.burn(&4, &500), (100, 400));
    assert_eq!(s.pocket.pocket(&4).held, 0);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.burned_total), (100, 400));
    assert_all_backed(&s, &[3, 4]);

    // Loan 3 recovered in full: its stakers get the 100 left, as if loan 4
    // had defaulted first.
    assert_eq!(s.pocket.release(&3, &500, &0), 100);
    assert_all_backed(&s, &[3, 4]);
}

#[test]
fn a_write_down_is_not_burned_from_younger_pockets() {
    // Loan 3 defaults with only 100 in the vault. New stakers join after
    // it, and loan 4 defaults on their PLUSD: they never pay for loan 3.
    let s = setup();
    staker(&s, 100);
    assert_eq!(default_at(&s, 3, 500, 200), 100);
    // The empty vault refuses stakes until something lifts it to 1% of par
    // (1 of the 100 shares at offset 0): yield vesting into it, or this.
    s.e.ledger().set_sequence_number(201);
    s.plusd_admin.mint(&s.vault.address, &1);
    staker(&s, 1_000);
    assert_eq!(default_at(&s, 4, 500, 202), 500);

    s.e.ledger().set_sequence_number(300);
    assert_eq!(s.pocket.burn(&3, &500), (100, 0));
    assert_eq!(s.pocket.pocket(&4).held, 500);
    assert_all_backed(&s, &[3, 4]);
}

#[test]
fn released_principal_is_not_reached_by_a_later_write_down() {
    // Case 2 with the recovery first: the older pocket's principal is
    // already released to its holders, so the write-down finds nothing
    // to cover the rest with. The minter's unabsorbed total takes it.
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);

    s.e.ledger().set_sequence_number(300);
    assert_eq!(s.pocket.release(&3, &500, &0), 500);
    assert_eq!(s.pocket.burn(&4, &500), (100, 0));
    assert_all_backed(&s, &[3, 4]);
}

#[test]
fn holding_lists_the_pockets_with_plusd() {
    let s = setup();
    staker(&s, 500);
    default_at(&s, 3, 500, 200);
    // The vault is empty: loan 4's pocket opens with nothing.
    assert_eq!(default_at(&s, 4, 500, 201), 0);
    assert_eq!(s.pocket.holding(), vec![&s.e, 3]);

    s.e.ledger().set_sequence_number(300);
    let released = s.pocket.release(&3, &500, &0);
    assert_eq!(s.pocket.holding().len(), 0);
    s.pocket.unrelease(&3, &released, &0);
    assert_eq!(s.pocket.holding(), vec![&s.e, 3]);
    s.pocket.burn(&3, &500);
    assert_eq!(s.pocket.holding().len(), 0);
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
