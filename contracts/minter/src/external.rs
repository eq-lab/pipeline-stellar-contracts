//! Every cross-contract call the minter makes, in one place. The one
//! counterpart that doesn't exist yet (the factory's `sync_debt`) is called
//! through an assumed interface, so adjusting it later touches this file only.
use soroban_sdk::{
    auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation},
    panic_with_error,
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, IntoVal, Symbol, Val, Vec,
};
use stellar_access::ownable;

use crate::{error::MinterError, interface, storage as store};

// ################## ACCESS MANAGER ##################

fn manager(e: &Env) -> Address {
    ownable::get_owner(e).unwrap_or_else(|| panic_with_error!(e, MinterError::NotInitialized))
}

/// `AccessManager::execute(target, function, args, caller = this contract)`:
/// the manager checks the role it maps to `function` on `target`, then
/// invokes the call.
pub fn am_execute(e: &Env, target: &Address, function: &str, args: Vec<Val>) -> Val {
    let call_args = vec![
        e,
        target.into_val(e),
        Symbol::new(e, function).into_val(e),
        args.into_val(e),
        e.current_contract_address().into_val(e),
    ];
    e.invoke_contract::<Val>(&manager(e), &Symbol::new(e, "execute"), call_args)
}

/// `AccessManager::can_call(caller, this contract, function)`.
pub fn am_can_call(e: &Env, caller: &Address, function: &str) -> interface::CanCall {
    e.invoke_contract(
        &manager(e),
        &Symbol::new(e, "can_call"),
        vec![
            e,
            caller.into_val(e),
            e.current_contract_address().into_val(e),
            Symbol::new(e, function).into_val(e),
        ],
    )
}

// ################## PLUSD ##################

/// PLUSD is admin'd by the access-manager, so the mint is relayed through it.
pub fn plusd_mint(e: &Env, to: &Address, amount: i128) {
    am_execute(
        e,
        &store::plusd(e),
        "mint",
        vec![e, to.into_val(e), amount.into_val(e)],
    );
}

/// Burns from this contract's own balance.
pub fn plusd_burn(e: &Env, amount: i128) {
    TokenClient::new(e, &store::plusd(e)).burn(&e.current_contract_address(), &amount);
}

pub fn plusd_transfer(e: &Env, from: &Address, to: &Address, amount: i128) {
    TokenClient::new(e, &store::plusd(e)).transfer(from, to, &amount);
}

/// Traps if `who` has no PLUSD trustline.
pub fn plusd_authorized(e: &Env, who: &Address) -> bool {
    StellarAssetClient::new(e, &store::plusd(e)).authorized(who)
}

// ################## sPLUSD VAULT ##################

/// Stakes `amount` of this contract's PLUSD into the vault, minting shares to
/// `receiver`. The vault pulls the PLUSD with a nested `transfer(this ->
/// vault)`, which this contract pre-authorizes. Returns the shares minted.
pub fn vault_deposit(e: &Env, amount: i128, receiver: &Address) -> i128 {
    let this = e.current_contract_address();
    let vault = store::staked_plusd(e);
    e.authorize_as_current_contract(vec![
        e,
        InvokerContractAuthEntry::Contract(SubContractInvocation {
            context: ContractContext {
                contract: store::plusd(e),
                fn_name: Symbol::new(e, "transfer"),
                args: vec![
                    e,
                    this.clone().into_val(e),
                    vault.clone().into_val(e),
                    amount.into_val(e),
                ],
            },
            sub_invocations: vec![e],
        }),
    ]);
    e.invoke_contract(
        &vault,
        &Symbol::new(e, "deposit"),
        vec![
            e,
            amount.into_val(e),
            receiver.into_val(e),
            this.clone().into_val(e),
            this.into_val(e),
        ],
    )
}

/// `sPLUSD.pull(caller, amount) -> pulled`. Moves up to `amount` of the
/// vault's PLUSD to this contract and returns what it could.
pub fn vault_pull(e: &Env, amount: i128) -> i128 {
    e.invoke_contract(
        &store::staked_plusd(e),
        &Symbol::new(e, "pull"),
        vec![
            e,
            e.current_contract_address().into_val(e),
            amount.into_val(e),
        ],
    )
}

/// `sPLUSD.burn_shares(caller, owner, shares) -> assets`. Burns `owner`'s
/// shares and moves the PLUSD they were worth to this contract.
pub fn vault_burn_shares(e: &Env, owner: &Address, shares: i128) -> i128 {
    e.invoke_contract(
        &store::staked_plusd(e),
        &Symbol::new(e, "burn_shares"),
        vec![
            e,
            e.current_contract_address().into_val(e),
            owner.into_val(e),
            shares.into_val(e),
        ],
    )
}

// ################## LOAN REGISTRY ##################

/// Returns the registry's index for the new disbursement.
pub fn registry_disburse(e: &Env, loan_id: u32, amount: u128) -> u32 {
    e.invoke_contract(
        &store::loan_registry(e),
        &Symbol::new(e, "disburse"),
        vec![e, loan_id.into_val(e), amount.into_val(e)],
    )
}

pub fn registry_undisburse(e: &Env, loan_id: u32, index: u32, amount: u128) {
    e.invoke_contract::<()>(
        &store::loan_registry(e),
        &Symbol::new(e, "undisburse"),
        vec![
            e,
            loan_id.into_val(e),
            index.into_val(e),
            amount.into_val(e),
        ],
    );
}

pub fn registry_record_payment(e: &Env, loan_id: u32, repayment: &interface::RepaymentData) -> u32 {
    e.invoke_contract(
        &store::loan_registry(e),
        &Symbol::new(e, "record_payment"),
        vec![e, loan_id.into_val(e), repayment.into_val(e)],
    )
}

pub fn registry_unrecord_payment(
    e: &Env,
    loan_id: u32,
    repayment_id: u32,
) -> interface::RepaymentData {
    e.invoke_contract(
        &store::loan_registry(e),
        &Symbol::new(e, "unrecord_payment"),
        vec![e, loan_id.into_val(e), repayment_id.into_val(e)],
    )
}

/// Whether the loan's PLUSD was carved out to its pocket (set by its first
/// `set_default`, never cleared).
pub fn registry_carved_out(e: &Env, loan_id: u32) -> bool {
    let money: interface::LoanMoney = e.invoke_contract(
        &store::loan_registry(e),
        &Symbol::new(e, "loan_money"),
        vec![e, loan_id.into_val(e)],
    );
    money.carved_out
}

pub fn registry_outstanding_total(e: &Env) -> u128 {
    e.invoke_contract(
        &store::loan_registry(e),
        &Symbol::new(e, "outstanding_total"),
        vec![e],
    )
}

pub fn registry_unabsorbed_total(e: &Env) -> u128 {
    e.invoke_contract(
        &store::loan_registry(e),
        &Symbol::new(e, "unabsorbed_total"),
        vec![e],
    )
}

// ################## FACTORY ##################

/// Assumed: `factory.sync_debt(loan_id)`. Best effort: `false` on any failure.
pub fn factory_sync_debt(e: &Env, loan_id: u32) -> bool {
    matches!(
        e.try_invoke_contract::<Val, soroban_sdk::Error>(
            &store::factory(e),
            &Symbol::new(e, "sync_debt"),
            vec![e, loan_id.into_val(e)],
        ),
        Ok(Ok(_))
    )
}

// ################## POCKET ##################

/// `pocket.release(loan_id, principal, interest) -> released`: the principal
/// actually released (capped at what the pocket holds).
pub fn pocket_release(e: &Env, loan_id: u32, principal: i128, interest: i128) -> i128 {
    e.invoke_contract(
        &store::pocket(e),
        &Symbol::new(e, "release"),
        vec![
            e,
            loan_id.into_val(e),
            principal.into_val(e),
            interest.into_val(e),
        ],
    )
}

/// `pocket.unrelease(loan_id, principal, interest)`, with the principal
/// `release` returned.
pub fn pocket_unrelease(e: &Env, loan_id: u32, principal: i128, interest: i128) {
    e.invoke_contract::<()>(
        &store::pocket(e),
        &Symbol::new(e, "unrelease"),
        vec![
            e,
            loan_id.into_val(e),
            principal.into_val(e),
            interest.into_val(e),
        ],
    );
}

// ################## USDC ##################

/// A failed read is `None`.
pub fn usdc_balance(e: &Env, who: &Address) -> Option<i128> {
    e.try_invoke_contract::<i128, soroban_sdk::Error>(
        &store::usdc(e),
        &Symbol::new(e, "balance"),
        vec![e, who.into_val(e)],
    )
    .ok()
    .and_then(|r| r.ok())
}

/// A missing trustline makes `authorized` fail.
pub fn usdc_has_trustline(e: &Env, who: &Address) -> bool {
    StellarAssetClient::new(e, &store::usdc(e))
        .try_authorized(who)
        .is_ok_and(|r| r.is_ok())
}

// ################## VAULT (CONSTRUCTION) ##################

/// The vault's underlying asset (PLUSD).
pub fn vault_asset(e: &Env, vault: &Address) -> Address {
    e.invoke_contract(vault, &Symbol::new(e, "query_asset"), vec![e])
}
