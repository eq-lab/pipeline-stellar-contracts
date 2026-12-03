#![cfg(test)]
extern crate std;

use access_manager::{AccessManager, AccessManagerClient};
use soroban_sdk::{
    contract, contractimpl, contracttype,
    testutils::{Address as _, Events as _, IssuerFlags, Ledger as _},
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, Event, IntoVal, MuxedAddress, String, Symbol,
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

#[contracttype]
enum MockKey {
    Outstanding(u32),
    Status(u32),
}

/// The registry's `LoanStatus` as the pocket reads it, plus a variant the
/// registry does not have (yet).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MockStatus {
    Default,
    Closed,
    Unknown,
}

/// The loan registry as the pocket reads it: each loan's outstanding (one
/// persistent entry per loan, as in the registry) and status. The tests move
/// the outstanding as the registry would before it (or the minter) calls the
/// pocket.
#[contract]
pub struct MockRegistry;

#[contractimpl]
impl MockRegistry {
    pub fn set_outstanding(e: Env, loan_id: u32, amount: u128) {
        e.storage()
            .persistent()
            .set(&MockKey::Outstanding(loan_id), &amount);
    }

    pub fn set_status(e: Env, loan_id: u32, status: MockStatus) {
        e.storage()
            .persistent()
            .set(&MockKey::Status(loan_id), &status);
    }

    pub fn close(e: Env, loan_id: u32) {
        Self::set_status(e, loan_id, MockStatus::Closed);
    }

    pub fn outstanding(e: Env, loan_id: u32) -> u128 {
        e.storage()
            .persistent()
            .get(&MockKey::Outstanding(loan_id))
            .unwrap_or(0)
    }

    pub fn status(e: Env, loan_id: u32) -> MockStatus {
        e.storage()
            .persistent()
            .get(&MockKey::Status(loan_id))
            .unwrap_or(MockStatus::Default)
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
    registry: MockRegistryClient<'a>,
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
    let loan_registry = e.register(MockRegistry, ());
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
        registry: MockRegistryClient::new(&e, &loan_registry),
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
    default_at(s, LOAN, amount, 200)
}

/// What the minter's `repay` does for a carved-out loan.
fn recover(s: &Setup, principal: i128, interest: i128) -> i128 {
    recover_loan(s, LOAN, principal, interest)
}

/// [`recover`] for any loan: the registry books the principal first.
fn recover_loan(s: &Setup, loan: u32, principal: i128, interest: i128) -> i128 {
    move_outstanding(s, loan, -principal);
    if interest > 0 {
        s.plusd_admin.mint(&s.pocket.address, &interest);
    }
    s.pocket.release(&loan, &principal, &interest)
}

/// What the registry's `write_down` does: books it, then burns.
fn write_down(s: &Setup, loan: u32, amount: i128) -> (i128, i128) {
    move_outstanding(s, loan, -amount);
    s.pocket.burn(&loan, &amount)
}

/// What the minter's `reverse_repay` does for a recovery `release` freed
/// `freed` of.
fn reverse(s: &Setup, loan: u32, principal: i128, freed: i128, interest: i128) {
    move_outstanding(s, loan, principal);
    s.pocket.unrelease(&loan, &freed, &interest);
}

fn move_outstanding(s: &Setup, loan: u32, delta: i128) {
    let outstanding = s.registry.outstanding(&loan) as i128 + delta;
    s.registry.set_outstanding(&loan, &(outstanding as u128));
}

/// PLUSD the pocket holds for its holders: held + reserved + released −
/// claimed.
fn owed_to_holders(p: &PocketData) -> i128 {
    p.held + p.reserved + p.released_total - p.claimed_total
}

/// The pocket holds exactly the PLUSD it owes.
fn assert_backed(s: &Setup) {
    assert_all_backed(s, &[LOAN]);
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
fn a_recovery_fills_the_loans_uncovered_part_first() {
    let s = setup();
    staker(&s, 300);
    // The vault covers only 300 of a 500 outstanding.
    assert_eq!(default_loan(&s, 500), 300);

    // The first 200 of principal repays the part no PLUSD here backs; only
    // the rest frees the stakers' PLUSD.
    assert_eq!(recover(&s, 450, 10), 250);
    let p = s.pocket.pocket(&LOAN);
    assert_eq!((p.held, p.reserved), (50, 0));
    assert_eq!((p.released_total, p.released_principal), (260, 250));
    assert_backed(&s);

    // Paid in full: the stakers get all their PLUSD back.
    assert_eq!(recover(&s, 50, 0), 50);
    let p = s.pocket.pocket(&LOAN);
    assert_eq!((p.held, p.released_total), (0, 310));
    assert_backed(&s);
}

/// The same partial recovery and write-down, in either order: the stakers'
/// 300 takes the loss before the PLUSD outside the vault does.
#[test]
fn a_recovery_and_a_write_down_split_the_same_way_in_either_order() {
    for recovery_first in [true, false] {
        let s = setup();
        staker(&s, 300);
        default_loan(&s, 500);
        let burned = if recovery_first {
            recover(&s, 100, 0);
            write_down(&s, LOAN, 400).0
        } else {
            let burned = write_down(&s, LOAN, 400).0;
            recover(&s, 100, 0);
            burned
        };
        let p = s.pocket.pocket(&LOAN);
        assert_eq!((burned, p.released_total, p.held), (300, 0, 0));
        assert_backed(&s);
    }
}

#[test]
fn write_downs_burn_from_held_only() {
    let s = setup();
    staker(&s, 1_000);
    default_loan(&s, 500);
    recover(&s, 200, 0);

    // More than the registry would allow, to show the released 200 is safe.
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
    let freed = recover(&s, 200, 50);

    reverse(&s, LOAN, 200, freed, 50);

    let p = s.pocket.pocket(&LOAN);
    assert_eq!(p.held, 500);
    assert_eq!((p.released_total, p.released_principal), (0, 0));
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
    assert_eq!(
        s.pocket.try_unrelease(&LOAN, &0, &51),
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
    assert_eq!(write_down(&s, LOAN, 400), (400, 0));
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
    assert_eq!(write_down(&s, LOAN, 1_000), (0, 0));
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

#[test]
fn anyone_can_settle() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 500, 0);
    recover_loan(&s, 4, 500, 0);
    s.e.mock_auths(&[]);
    assert_eq!(s.pocket.settle(&3), 400);
}

// ################## COVER ##################

/// Defaults `loan` at `ledger` with `amount` outstanding: carves it out of
/// the vault.
fn default_at(s: &Setup, loan: u32, amount: i128, ledger: u32) -> i128 {
    s.e.ledger().set_sequence_number(ledger);
    s.registry.set_outstanding(&loan, &(amount as u128));
    s.vault.carve_out(&s.loan_registry, &loan, &amount)
}

/// [`assert_backed`] over several pockets.
fn assert_all_backed(s: &Setup, loans: &[u32]) {
    let owed: i128 = loans
        .iter()
        .map(|l| owed_to_holders(&s.pocket.pocket(l)))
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
    assert_eq!(write_down(&s, 4, 500), (100, 400));
    assert_eq!(s.pocket.pocket(&4).held, 0);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.burned_total), (100, 400));
    assert_all_backed(&s, &[3, 4]);

    // Loan 3 recovered in full: its first 400 refills what was burned for
    // loan 4, and its stakers get the 100 left, as if loan 4 had defaulted
    // first.
    assert_eq!(recover_loan(&s, 3, 500, 0), 100);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.reserved, p.released_total), (0, 0, 100));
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
    assert_eq!(write_down(&s, 3, 500), (100, 0));
    assert_eq!(s.pocket.pocket(&4).held, 500);
    assert_all_backed(&s, &[3, 4]);
}

/// Certora M-03, case 2 in the report's order: loan 3 is recovered before
/// loan 4 is written down. Loan 3's pocket keeps back the 400 loan 4's
/// pocket lacks, and the write-down burns it: the same end as with the
/// write-down first (above), and nothing is left unabsorbed.
#[test]
fn repaid_principal_is_kept_back_for_what_a_younger_default_lacks() {
    let s = setup();
    let a = staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    assert_eq!(s.pocket.exposure(&3), 400);
    assert_eq!(s.pocket.exposure(&4), 0);

    s.e.ledger().set_sequence_number(300);
    assert_eq!(recover_loan(&s, 3, 500, 7), 500);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.reserved), (0, 400));
    assert_eq!((p.released_total, p.released_principal), (107, 100));
    assert_eq!(s.pocket.claimable(&a, &3), 107);
    assert_eq!(s.pocket.holding(), vec![&s.e, 3, 4]);
    assert_all_backed(&s, &[3, 4]);

    assert_eq!(write_down(&s, 4, 500), (100, 400));
    let p = s.pocket.pocket(&3);
    assert_eq!(
        (p.reserved, p.burned_total, p.released_total),
        (0, 400, 107)
    );
    assert_eq!(s.pocket.claim(&a, &3), 107);
    assert_eq!(s.pocket.holding().len(), 0);
    assert_all_backed(&s, &[3, 4]);
}

/// Both orders of case 2 leave every pocket and holder in the same place.
#[test]
fn case_two_ends_the_same_in_either_order() {
    let end = |recovery_first: bool| {
        let s = setup();
        let a = staker(&s, 600);
        default_at(&s, 3, 500, 200);
        default_at(&s, 4, 500, 201);
        s.e.ledger().set_sequence_number(300);
        if recovery_first {
            recover_loan(&s, 3, 500, 0);
            write_down(&s, 4, 500);
        } else {
            write_down(&s, 4, 500);
            recover_loan(&s, 3, 500, 0);
        }
        s.pocket.settle(&3);
        assert_all_backed(&s, &[3, 4]);
        let (p3, p4) = (s.pocket.pocket(&3), s.pocket.pocket(&4));
        (
            s.pocket.claimable(&a, &3),
            p3.held + p3.reserved,
            p3.burned_total + p4.burned_total,
            s.plusd.balance(&s.pocket.address),
        )
    };
    assert_eq!(end(true), end(false));
    assert_eq!(end(true), (100, 0, 500, 100));
}

#[test]
fn kept_back_principal_is_released_once_the_younger_loan_is_recovered() {
    let s = setup();
    let a = staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 500, 0);
    assert_eq!(s.pocket.pocket(&3).reserved, 400);

    // Loan 4 repaid in full: 400 fills its uncovered part, 100 frees its own
    // pocket. Loan 3's pocket no longer needs to keep anything back, and
    // `settle` releases it.
    assert_eq!(recover_loan(&s, 4, 500, 0), 100);
    assert_eq!(s.pocket.exposure(&3), 0);
    assert_eq!(s.pocket.releasable(&3), 400);
    assert_eq!(s.pocket.claimable(&a, &3), 100);
    assert_eq!(s.pocket.pocket(&3).reserved, 400);

    assert_eq!(s.pocket.settle(&3), 400);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.reserved, p.released_total), (0, 500));
    assert_eq!(s.pocket.settle(&3), 0);
    assert_eq!(s.pocket.claim(&a, &3), 500);
    assert_eq!(s.pocket.claim(&a, &4), 100);
    assert_all_backed(&s, &[3, 4]);
}

/// `claim` pays only what is released, so what it reads and writes does not
/// depend on other loans; `settle` releases what is no longer needed.
#[test]
fn claim_pays_only_what_is_released() {
    let s = setup();
    let a = staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 500, 0);
    // Part of loan 4 is repaid: it fills 150 of the 400 it lacks.
    assert_eq!(recover_loan(&s, 4, 150, 0), 0);
    assert_eq!(s.pocket.exposure(&3), 250);

    assert_eq!(s.pocket.claim(&a, &3), 100);
    assert_eq!(s.pocket.releasable(&3), 150);
    assert_eq!(s.pocket.settle(&3), 150);
    assert_eq!(s.pocket.claim(&a, &3), 150);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.reserved, p.released_total), (250, 250));
    assert_all_backed(&s, &[3, 4]);
}

/// The minter's case: a write-down of another loan charged loan 3's pocket,
/// then loan 3 is partly recovered and the rest written off. The recovery
/// refills the charge before the stakers get anything, so their 1_000 takes
/// both losses (900) and nothing is left unabsorbed.
#[test]
fn a_charge_for_another_loan_is_refilled_before_the_stakers_are_paid() {
    let s = setup();
    let a = staker(&s, 1_000);
    default_at(&s, 3, 600, 200);
    assert_eq!(default_at(&s, 4, 600, 201), 400);

    s.e.ledger().set_sequence_number(300);
    assert_eq!(write_down(&s, 4, 600), (400, 200));
    assert_eq!(s.pocket.pocket(&3).held, 400);
    assert_eq!(recover_loan(&s, 3, 300, 0), 100);
    assert_eq!(write_down(&s, 3, 300), (300, 0));
    assert_eq!(s.pocket.claim(&a, &3), 100);
    assert_all_backed(&s, &[3, 4]);
}

#[test]
fn a_loss_of_the_vault_is_shared_by_held_and_kept_back_plusd() {
    let s = setup();
    staker(&s, 1_000);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 1_000, 201);
    s.e.ledger().set_sequence_number(300);
    // Loan 3's 500 is kept back: loan 4's pocket lacks 500.
    recover_loan(&s, 3, 500, 0);
    let p3 = s.pocket.pocket(&3);
    assert_eq!((p3.held, p3.reserved), (0, 500));

    // 300 over 500 kept back / 500 held: 150 each.
    assert_eq!(s.pocket.cover(&300), 300);
    let (p3, p4) = (s.pocket.pocket(&3), s.pocket.pocket(&4));
    assert_eq!((p3.reserved, p3.burned_total), (350, 150));
    assert_eq!((p4.held, p4.burned_total), (350, 150));
    assert_all_backed(&s, &[3, 4]);
}

#[test]
fn unrelease_restores_only_what_was_not_burned_meanwhile() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    s.e.ledger().set_sequence_number(300);
    let freed = recover_loan(&s, 3, 500, 10);
    write_down(&s, 4, 500);

    // The recovery bounces: 100 was released, 400 burned for loan 4. Loan 3
    // is back to 500 outstanding with 100 here: as if loan 4 had been
    // written down first.
    reverse(&s, 3, 500, freed, 10);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.reserved), (100, 0));
    assert_eq!((p.released_total, p.released_principal), (0, 0));
    assert_eq!(p.burned_total, 400);
    assert_all_backed(&s, &[3, 4]);
}

/// Two recoveries of loan 3: the first released (nothing younger lacked
/// PLUSD yet), the second kept back for loan 4. Reversing one of them leaves
/// 100 repaid, split again by what loan 4 lacks today: kept back.
#[test]
fn a_reversal_splits_the_repaid_principal_left_by_todays_exposure() {
    let s = setup();
    let a = staker(&s, 600);
    default_at(&s, 3, 500, 200);
    assert_eq!(recover_loan(&s, 3, 100, 0), 100);
    assert_eq!(s.pocket.pocket(&3).released_principal, 100);
    // Loan 4 defaults on the vault's last 100 and lacks 400.
    assert_eq!(default_at(&s, 4, 500, 201), 100);
    assert_eq!(recover_loan(&s, 3, 100, 0), 100);
    assert_eq!(s.pocket.pocket(&3).reserved, 100);

    reverse(&s, 3, 100, 100, 0);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.reserved, p.released_principal), (400, 100, 0));
    assert_eq!(s.pocket.claimable(&a, &3), 0);
    assert_all_backed(&s, &[3, 4]);
}

/// With nothing lacking any more, the principal left after a reversal is
/// released again.
#[test]
fn a_reversal_releases_what_no_younger_default_needs() {
    let s = setup();
    let a = staker(&s, 1_000);
    default_at(&s, 3, 500, 200);
    let first = recover_loan(&s, 3, 100, 0);
    recover_loan(&s, 3, 100, 0);
    reverse(&s, 3, 100, first, 0);
    let unreleased = event::Unreleased {
        loan_id: 3,
        principal: 100,
        restored: 100,
        released: 100,
        reserved: 0,
        interest: 0,
    };
    assert_eq!(
        s.e.events()
            .all()
            .filter_by_contract(&s.pocket.address)
            .events(),
        [unreleased.to_xdr(&s.e, &s.pocket.address)]
    );
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.reserved, p.released_principal), (400, 0, 100));
    assert_eq!(s.pocket.claimable(&a, &3), 100);
    assert_backed(&s);
}

#[test]
fn defaults_in_the_same_ledger_keep_back_for_each_other() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 200);
    assert_eq!(s.pocket.exposure(&3), 400);
    assert_eq!(s.pocket.exposure(&4), 0);
    // Loan 4 lacks 400; recovering it frees nothing until that is repaid.
    assert_eq!(recover_loan(&s, 4, 400, 0), 0);
    assert_eq!(recover_loan(&s, 3, 500, 0), 500);
    assert_eq!(s.pocket.pocket(&3).reserved, 0);
}

/// `cover` settles first, and still keeps back for a default in the same
/// ledger.
#[test]
fn a_loss_of_the_vault_keeps_back_for_a_default_in_the_same_ledger() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 200);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 500, 0);
    assert_eq!(s.pocket.cover(&50), 50);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.reserved, p.released_total), (360, 100));
    assert_eq!(write_down(&s, 4, 500), (90, 360));
    assert_all_backed(&s, &[3, 4]);
}

/// A loss charged to a pocket burns its kept-back principal before the PLUSD
/// backing its own loan. Otherwise, once the younger loan needs nothing,
/// `settle` would release principal the pocket's own write-down still needs.
#[test]
fn a_loss_takes_kept_back_principal_before_what_backs_the_loans_outstanding() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    s.e.ledger().set_sequence_number(300);
    // Loan 3 repays 300 of 500: all of it is kept back for loan 4.
    assert_eq!(recover_loan(&s, 3, 300, 0), 300);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.reserved), (200, 300));
    assert_eq!(s.pocket.cover(&50), 50);
    let p = s.pocket.pocket(&3);
    assert_eq!((p.held, p.reserved), (200, 259));

    recover_loan(&s, 4, 500, 0);
    assert_eq!(s.pocket.settle(&3), 259);
    assert_eq!(write_down(&s, 3, 200), (200, 0));
    assert_all_backed(&s, &[3, 4]);
}

/// `(loan_id, snapshot_ledger, held)` of each listed carved-out loan.
fn carved(s: &Setup) -> std::vec::Vec<(u32, u32, i128)> {
    s.pocket
        .carved_out()
        .iter()
        .map(|l| (l.loan_id, l.snapshot_ledger, l.held))
        .collect()
}

#[test]
fn the_carved_out_list_follows_each_pockets_held() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    assert_eq!(carved(&s), [(3, 200, 500), (4, 201, 100)]);

    s.e.ledger().set_sequence_number(300);
    s.pocket.cover(&50);
    assert_eq!(carved(&s), [(3, 200, 459), (4, 201, 91)]);
    write_down(&s, 4, 500);
    assert_eq!(carved(&s), [(3, 200, 50), (4, 201, 0)]);
}

#[test]
fn settle_stops_tracking_closed_loans() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    default_at(&s, 5, 100, 202);

    s.e.ledger().set_sequence_number(300);
    write_down(&s, 4, 500);
    s.registry.close(&4);
    // A recovery reads the younger loans but leaves the list alone.
    recover_loan(&s, 3, 500, 0);
    let ids = |s: &Setup| carved(s).iter().map(|l| l.0).collect::<std::vec::Vec<_>>();
    assert_eq!(ids(&s), [3, 4, 5]);

    // `settle` reads only the loans whose pocket opened with its own or
    // later: loan 5's leaves closed loan 4 listed.
    s.pocket.settle(&5);
    assert_eq!(ids(&s), [3, 4, 5]);

    // `settle` drops the closed loan it reads; open ones stay.
    s.pocket.settle(&3);
    assert_eq!(ids(&s), [3, 5]);
    s.registry.close(&3);
    s.pocket.settle(&3);
    assert_eq!(ids(&s), [5]);
}

#[test]
fn a_status_the_pocket_does_not_know_reads_as_not_closed() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 500, 0);
    s.registry.set_status(&3, &MockStatus::Unknown);
    assert_eq!(s.pocket.settle(&3), 0);
    assert_eq!(carved(&s).len(), 1);
}

/// The reviewer's M1: loan 3 is recovered and keeps back 50 for loan 4,
/// whose own recovery then fills that gap. A vault loss and loan 4's
/// write-off come next. `cover` settles every pocket first, so it makes no
/// difference whether anyone called `settle` before. Loan 3's 50 is released
/// either way, so the 20 the vault loss took from loan 4's pocket is left
/// unabsorbed at its write-off: principal once released is out of reach.
fn vault_loss_after_the_younger_gap_is_filled(settle_first: bool) -> (i128, (i128, i128), i128) {
    let s = setup();
    let a = staker(&s, 150);
    default_at(&s, 3, 100, 200);
    assert_eq!(default_at(&s, 4, 100, 201), 50);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 100, 0);
    assert_eq!(s.pocket.pocket(&3).reserved, 50);
    recover_loan(&s, 4, 50, 0);
    assert_eq!(s.pocket.releasable(&3), 50);
    if settle_first {
        s.pocket.settle(&3);
    }
    let covered = s.pocket.cover(&20);
    let burned = write_down(&s, 4, 50);
    assert_all_backed(&s, &[3, 4]);
    (covered, burned, s.pocket.claimable(&a, &3))
}

#[test]
fn a_loss_of_the_vault_does_not_depend_on_who_settled_before() {
    let settled = vault_loss_after_the_younger_gap_is_filled(true);
    assert_eq!(vault_loss_after_the_younger_gap_is_filled(false), settled);
    assert_eq!(settled, (20, (30, 0), 100));
}

/// Loan 3 keeps back 200 for loan 5, whose partial recovery then fills half
/// of that: 100 is no longer needed. `burn` cannot settle first (the
/// registry is calling it), so the write-off charges loan 3's pocket on its
/// 200 unless someone settled. That moves the split between the older
/// pockets, not the total covered.
fn write_down_with_principal_no_longer_needed(settle_first: bool) -> (i128, i128, i128) {
    let s = setup();
    staker(&s, 1_000);
    default_at(&s, 3, 300, 200);
    default_at(&s, 4, 300, 201);
    assert_eq!(default_at(&s, 5, 600, 202), 400);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 300, 0);
    assert_eq!(recover_loan(&s, 5, 100, 0), 0);
    assert_eq!(s.pocket.releasable(&3), 100);
    if settle_first {
        s.pocket.settle(&3);
    }
    let (burned, covered) = write_down(&s, 5, 500);
    assert_all_backed(&s, &[3, 4, 5]);
    (burned, covered, s.pocket.pocket(&3).burned_total)
}

#[test]
fn principal_no_longer_needed_changes_only_which_older_pocket_pays() {
    let (burned, covered, loan_3_paid) = write_down_with_principal_no_longer_needed(false);
    assert_eq!((burned, covered, loan_3_paid), (400, 100, 40));
    let (burned, covered, loan_3_paid) = write_down_with_principal_no_longer_needed(true);
    assert_eq!((burned, covered, loan_3_paid), (400, 100, 25));
}

/// The reviewer's M2: two older pockets (100 and 300) and a younger loan
/// that lacks 40. Nothing is left unabsorbed in either order, but which
/// older pocket pays the 40 depends on whether the older loans were
/// recovered first: the pro-rata split is taken when the write-down lands.
fn older_pockets_paid(recoveries_first: bool) -> (i128, i128) {
    let s = setup();
    staker(&s, 420);
    default_at(&s, 3, 100, 200);
    default_at(&s, 4, 300, 201);
    assert_eq!(default_at(&s, 5, 60, 202), 20);
    s.e.ledger().set_sequence_number(300);
    if recoveries_first {
        recover_loan(&s, 3, 100, 0);
        recover_loan(&s, 4, 300, 0);
        assert_eq!(write_down(&s, 5, 60), (20, 40));
    } else {
        assert_eq!(write_down(&s, 5, 60), (20, 40));
        recover_loan(&s, 3, 100, 0);
        recover_loan(&s, 4, 300, 0);
    }
    s.pocket.settle(&3);
    s.pocket.settle(&4);
    assert_all_backed(&s, &[3, 4, 5]);
    (
        s.pocket.pocket(&3).released_total,
        s.pocket.pocket(&4).released_total,
    )
}

#[test]
fn which_older_pocket_pays_can_depend_on_the_order() {
    assert_eq!(older_pockets_paid(false), (90, 270));
    assert_eq!(older_pockets_paid(true), (80, 280));
}

/// A younger recovery reversed after the older pocket released what it had
/// kept back: nothing is kept back for the gap the reversal reopens, so the
/// write-off goes unabsorbed. Needs an admin correction.
#[test]
fn a_younger_recovery_reversed_after_settle_is_not_kept_back_for_again() {
    let s = setup();
    staker(&s, 600);
    default_at(&s, 3, 500, 200);
    default_at(&s, 4, 500, 201);
    s.e.ledger().set_sequence_number(300);
    recover_loan(&s, 3, 500, 0);
    let freed = recover_loan(&s, 4, 500, 0);
    assert_eq!(s.pocket.settle(&3), 400);

    reverse(&s, 4, 500, freed, 0);
    assert_eq!(s.pocket.exposure(&3), 400);
    assert_eq!(write_down(&s, 4, 500), (100, 0));
    assert_all_backed(&s, &[3, 4]);
}

#[test]
fn holding_lists_the_pockets_with_plusd() {
    let s = setup();
    staker(&s, 1_000);
    default_at(&s, 3, 500, 200);
    assert_eq!(s.pocket.holding(), vec![&s.e, 3]);

    s.e.ledger().set_sequence_number(300);
    let freed = recover_loan(&s, 3, 500, 0);
    assert_eq!(s.pocket.holding().len(), 0);
    reverse(&s, 3, 500, freed, 0);
    assert_eq!(s.pocket.holding(), vec![&s.e, 3]);
    write_down(&s, 3, 500);
    assert_eq!(s.pocket.holding().len(), 0);

    // Kept-back principal counts: loan 5 lacks 500, so loan 4's stays.
    default_at(&s, 4, 500, 400);
    assert_eq!(default_at(&s, 5, 500, 401), 0);
    s.e.ledger().set_sequence_number(500);
    recover_loan(&s, 4, 500, 0);
    assert_eq!(s.pocket.holding(), vec![&s.e, 4]);
    write_down(&s, 5, 500);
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
