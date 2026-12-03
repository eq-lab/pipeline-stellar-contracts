use soroban_sdk::{contractevent, Address};

/// * topics - `["pocket_opened", loan_id: u32]`
/// * data - `[amount: i128, snapshot_ledger: u32, supply_at_snapshot: i128]`
#[contractevent]
#[derive(Clone)]
pub struct PocketOpened {
    #[topic]
    pub loan_id: u32,
    pub amount: i128,
    pub snapshot_ledger: u32,
    pub supply_at_snapshot: i128,
}

/// A recovery of `principal` and `interest`. `freed` of the principal left
/// `held` (the rest filled the loan's uncovered part first); `released` of
/// the pocket's repaid principal and the `interest` became claimable by the
/// snapshot holders, and `reserved` stays reserved for younger defaults.
///
/// * topics - `["released", loan_id: u32]`
/// * data - `[principal: i128, freed: i128, released: i128, reserved: i128,
///   interest: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Released {
    #[topic]
    pub loan_id: u32,
    pub principal: i128,
    pub freed: i128,
    pub released: i128,
    pub reserved: i128,
    pub interest: i128,
}

/// `settle` (or `cover`, which settles first): `released` of the pocket's
/// `reserved` became claimable, as the younger defaults no longer need it.
/// `reserved` is what is left.
///
/// * topics - `["settled", loan_id: u32]`
/// * data - `[released: i128, reserved: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Settled {
    #[topic]
    pub loan_id: u32,
    pub released: i128,
    pub reserved: i128,
}

/// A reversed recovery: `restored` of its `principal` went back to `held`
/// (the rest was burned for other losses while reserved), the `interest`
/// was burned, and the repaid principal left was split again: `released`
/// of it is claimable again, `reserved` stays reserved.
///
/// * topics - `["unreleased", loan_id: u32]`
/// * data - `[principal: i128, restored: i128, released: i128, reserved:
///   i128, interest: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Unreleased {
    #[topic]
    pub loan_id: u32,
    pub principal: i128,
    pub restored: i128,
    pub released: i128,
    pub reserved: i128,
    pub interest: i128,
}

/// A write-down of `amount`: `burned` from the loan's own pocket, `covered`
/// from older pockets (one `Covered` each).
///
/// * topics - `["burned", loan_id: u32]`
/// * data - `[amount: i128, burned: i128, covered: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Burned {
    #[topic]
    pub loan_id: u32,
    pub amount: i128,
    pub burned: i128,
    pub covered: i128,
}

/// `burned` from the loan's pocket for a loss elsewhere: the write-down of
/// `for_loan`, or a loss the vault could not take (`None`).
///
/// * topics - `["covered", loan_id: u32]`
/// * data - `[for_loan: Option<u32>, burned: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Covered {
    #[topic]
    pub loan_id: u32,
    pub for_loan: Option<u32>,
    pub burned: i128,
}

/// * topics - `["claimed", loan_id: u32, holder: Address]`
/// * data - `[paid: i128]`
#[contractevent]
#[derive(Clone)]
pub struct Claimed {
    #[topic]
    pub loan_id: u32,
    #[topic]
    pub holder: Address,
    pub paid: i128,
}

/// * topics - `["reporters_set"]`
/// * data - `[staked_plusd: Address, loan_registry: Address, minter: Address]`
#[contractevent]
#[derive(Clone)]
pub struct ReportersSet {
    pub staked_plusd: Address,
    pub loan_registry: Address,
    pub minter: Address,
}
