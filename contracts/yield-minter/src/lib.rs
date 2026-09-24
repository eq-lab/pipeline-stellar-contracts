#![no_std]
use soroban_sdk::{
    contract, contractimpl, panic_with_error, vec, Address, Env, IntoVal, Symbol, Val, Vec,
};
use stellar_access::ownable::{self, Ownable};
use ttl::extend_instance;

mod error;
mod event;
mod interface;
mod storage;

pub use error::YieldMinterError;

use stellar_macros::only_owner;
use storage as store;

#[cfg(test)]
mod test;

/// Relays a privileged call to `target` through the access-manager.
///
/// The access-manager owns/administers `target` (PLUSD and the loan registry);
/// this contract holds the role the manager maps to `function` on `target`, so
/// the manager checks that role and invokes the call on our behalf.
fn access_manager_invoke(e: &Env, target: &Address, function: &str, args: Vec<Val>) {
    let manager = ownable::get_owner(e)
        .unwrap_or_else(|| panic_with_error!(e, YieldMinterError::NotInitialized));
    let caller = e.current_contract_address();

    // AccessManager::execute(target, function, args, caller)
    let call_args = vec![
        e,
        target.into_val(e),
        Symbol::new(e, function).into_val(e),
        args.into_val(e),
        caller.into_val(e),
    ];
    e.invoke_contract::<Val>(&manager, &Symbol::new(e, "execute"), call_args);
}

fn to_i128(e: &Env, amount: u128) -> i128 {
    i128::try_from(amount)
        .unwrap_or_else(|_| panic_with_error!(e, YieldMinterError::AmountOverflow))
}

#[contract]
pub struct YieldMinter;

#[contractimpl]
impl YieldMinter {
    /// # Arguments
    ///
    /// * `access_manager` - The manager that controls access to this contract's
    ///   methods and owns PLUSD and the loan registry.
    /// * `staked_plusd` - The sPLUSD vault; its underlying asset is taken as PLUSD.
    /// * `loan_registry` - The loan registry to read repayments from and mark minted.
    /// * `treasury` - Recipient of the fee portion of minted yield.
    pub fn __constructor(
        e: &Env,
        access_manager: Address,
        staked_plusd: Address,
        loan_registry: Address,
        treasury: Address,
    ) {
        extend_instance(e);
        // PLUSD is the vault's underlying asset.
        let plusd: Address =
            e.invoke_contract(&staked_plusd, &Symbol::new(e, "query_asset"), vec![e]);

        ownable::set_owner(e, &access_manager);

        store::set_plusd(e, &plusd);
        store::set_staked_plusd(e, &staked_plusd);
        store::set_loan_registry(e, &loan_registry);
        store::set_treasury(e, &treasury);
    }

    /// Mints the yield for a recorded repayment: senior interest to the staked
    /// vault, fees to the treasury, then marks it minted on the registry.
    pub fn mint_yield(e: &Env, caller: Address, loan_id: u32, repayment_id: u32) {
        Self::ensure_can_call(e, &caller, "mint_yield");
        extend_instance(e);

        let repayment = Self::consume_yield(e, loan_id, repayment_id);

        let s_plusd_amount = repayment.senior_interest;
        let treasury_amount = repayment.mgmt_fee + repayment.perf_fee + repayment.oet_alloc;
        if s_plusd_amount == 0 && treasury_amount == 0 {
            panic_with_error!(e, YieldMinterError::ZeroAmounts);
        }

        Self::execute_mint_yield(e, s_plusd_amount, treasury_amount);
    }

    /// Updates the treasury address. Access controlled via the access-manager.
    #[only_owner]
    pub fn set_treasury(e: &Env, new_treasury: Address) {
        extend_instance(e);
        if store::treasury(e) == new_treasury {
            panic_with_error!(e, YieldMinterError::SameValue);
        }

        store::set_treasury(e, &new_treasury);

        event::TreasurySet {
            treasury: new_treasury.clone(),
        }
        .publish(e);
    }

    // ################## VIEWS ##################

    pub fn plusd(e: &Env) -> Address {
        store::plusd(e)
    }

    pub fn staked_plusd(e: &Env) -> Address {
        store::staked_plusd(e)
    }

    pub fn loan_registry(e: &Env) -> Address {
        store::loan_registry(e)
    }

    pub fn treasury(e: &Env) -> Address {
        store::treasury(e)
    }

    // ################## INTERNAL ##################

    /// Claims a recorded repayment's yield from the loan registry and returns
    /// its data.
    ///
    /// TODO: the reworked `loan-registry` no longer exposes `consume_yield`
    /// (it records and mints in one call, gated on its `minter`), so this
    /// fails against it until `mint_yield` is redesigned around that flow.
    fn consume_yield(e: &Env, loan_id: u32, repayment_id: u32) -> interface::RepaymentData {
        e.invoke_contract(
            &store::loan_registry(e),
            &Symbol::new(e, "consume_yield"),
            vec![e, loan_id.into_val(e), repayment_id.into_val(e)],
        )
    }

    /// Authorizes `caller` to invoke `function` on this contract by deferring to
    /// the access-manager — the same `require_auth` + `can_call` check that
    /// `AccessManager::execute` performs. All role/target policy lives on the
    /// manager; this contract holds none of its own.
    fn ensure_can_call(e: &Env, caller: &Address, function: &str) {
        caller.require_auth();
        // AccessManager::can_call(caller, target, function) -> CanCall
        let outcome: interface::CanCall = e.invoke_contract(
            &ownable::get_owner(e)
                .unwrap_or_else(|| panic_with_error!(e, YieldMinterError::NotInitialized)),
            &Symbol::new(e, "can_call"),
            vec![
                e,
                caller.into_val(e),
                e.current_contract_address().into_val(e),
                Symbol::new(e, function).into_val(e),
            ],
        );
        if !outcome.immediate {
            panic_with_error!(e, YieldMinterError::Unauthorized);
        }
    }

    fn execute_mint_yield(e: &Env, s_plusd_amount: u128, treasury_amount: u128) {
        let plusd = store::plusd(e);

        if s_plusd_amount != 0 {
            access_manager_invoke(
                e,
                &plusd,
                "mint",
                vec![
                    e,
                    store::staked_plusd(e).into_val(e),
                    to_i128(e, s_plusd_amount).into_val(e),
                ],
            );
        }
        if treasury_amount != 0 {
            let treasury = store::treasury(e);
            access_manager_invoke(
                e,
                &plusd,
                "mint",
                vec![
                    e,
                    treasury.into_val(e),
                    to_i128(e, treasury_amount).into_val(e),
                ],
            );
        }

        event::YieldMinted {
            s_plusd_amount,
            treasury_amount,
        }
        .publish(e);
    }
}

#[contractimpl(contracttrait)]
impl Ownable for YieldMinter {}
