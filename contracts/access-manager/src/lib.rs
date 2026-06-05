#![no_std]
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env, Symbol, Val, Vec};
use stellar_access::access_control::{self as ac, AccessControl};
use stellar_governance::timelock::{
    cancel_operation, execute_operation, get_min_delay, get_operation_state, hash_operation,
    schedule_operation, set_min_delay, Operation, OperationState,
};
use stellar_macros::only_role;

#[contract]
pub struct AccessManager;

#[contractimpl]
impl AccessManager {
    pub fn __constructor(e: &Env, admin: Address, min_delay: u32) {
        ac::set_admin(e, &admin);
        set_min_delay(e, min_delay);
    }

    pub fn min_delay(e: &Env) -> u32 {
        get_min_delay(e)
    }

    pub fn operation_state(e: &Env, id: BytesN<32>) -> OperationState {
        get_operation_state(e, &id)
    }

    #[only_role(caller, "proposer")]
    pub fn schedule(e: &Env, operation: Operation, delay: u32, caller: Address) -> BytesN<32> {
        schedule_operation(e, &operation, delay)
    }

    #[only_role(caller, "executor")]
    pub fn execute(e: &Env, operation: Operation, caller: Address) -> Val {
        if get_min_delay(e) == 0
            && get_operation_state(e, &hash_operation(e, &operation)) == OperationState::Unset
        {
            schedule_operation(e, &operation, 0);
        }

        execute_operation(e, &operation)
    }

    #[only_role(caller, "canceller")]
    pub fn cancel(e: &Env, operation_id: BytesN<32>, caller: Address) {
        cancel_operation(e, &operation_id);
    }
}

#[contractimpl(contracttrait)]
impl AccessControl for AccessManager {}

#[cfg(test)]
mod test;
