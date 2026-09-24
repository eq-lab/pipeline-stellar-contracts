use soroban_sdk::{contracttype, BytesN, String, Symbol};

/// How a cargo lot's value is assessed.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CargoValuationMode {
    StandardGoods,
    MetalConcentrate,
}

/// The instrument backing a receivable lot.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReceivableForm {
    OpenAccount,
    LC,
    BankGuarantee,
}

/// Physical-goods details for a `Cargo` lot.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoDetails {
    pub commodity: String,
    pub valuation_mode: CargoValuationMode,
}

/// Payment-obligation details for a `Receivable` lot.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivableDetails {
    /// sha256 of the obligor's data-room id.
    pub obligor_ref: BytesN<32>,
    pub due_date: u64,
    pub form: ReceivableForm,
}

/// What a lot represents: physical goods, or a buyer's payment obligation
/// assigned to the Trust.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LotKind {
    Cargo(CargoDetails),
    Receivable(ReceivableDetails),
}

/// The unit a lot's `quantity` is denominated in. `Usd` iff the lot is a
/// `Receivable`; cargo lots on the same loan must all share one unit (there
/// is one CARGO token per loan).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unit {
    Dmt,
    Mt,
    Bbl,
    Usd,
}

/// Lifecycle stage of a lot. Cargo uses the first five variants, receivables
/// the last four; `set_stage` only ever moves within the lot's own kind, and
/// never into a terminal one (`Delivered` / `Sold` / `Paid`), which only
/// `release` / `liquidate` can reach.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LotStage {
    Pledged,
    Afloat,
    InStorage,
    Delivered,
    Sold,
    Assigned,
    Acknowledged,
    Presented,
    Paid,
}

impl LotStage {
    pub fn is_terminal(&self) -> bool {
        matches!(self, LotStage::Delivered | LotStage::Sold | LotStage::Paid)
    }
}

/// Physical custody type backing a cargo lot.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocationType {
    Vessel,
    Warehouse,
    TankFarm,
    Other,
}

/// Where the financed collateral currently sits. `None` for a receivable.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub location_type: LocationType,
    pub identifier: String,
    pub tracking_url: String,
}

/// The controlling document/possession backing a lot.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlKind {
    EblToOrderOfTrust,
    NegotiableWr,
    Cma,
    Acknowledged,
    None,
}

/// A lot's control state. `None` doesn't count toward coverage; a receivable
/// counts only once `Acknowledged`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub kind: ControlKind,
    pub reference: String,
}

/// Supporting-document category.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocKind {
    Ebl,
    WarehouseReceipt,
    Assay,
    Insurance,
    SupplyContract,
    OfftakeContract,
    NoticeOfAssignment,
    LC,
    Inspection,
    Other,
}

/// A supporting document reference. Up to 16 per lot; no removal.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    pub kind: DocKind,
    pub sha256: BytesN<32>,
}

/// A valuation mark. `at` is the ledger time it was set; a USD lot is marked
/// at par (`10_000_000`, matching `quantity`'s 7dp scale) automatically by
/// `pledge`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub value_per_unit: i128,
    pub at: u64,
    pub benchmark: Symbol,
    pub report_hash: BytesN<32>,
}

/// A pledged lot of collateral, keyed by `(loan_id, lot_id)`.
///
/// `location` and `mark` are modeled as 0-or-1-element `Vec`s rather than
/// `Option<Location>` / `Option<Mark>`: this SDK version's `#[contracttype]`
/// derive cannot generate a spec for an `Option<T>` *field* of a custom
/// struct `T` (a bare `Option<T>` function parameter/return is fine, as used
/// elsewhere in this contract).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lot {
    pub kind: LotKind,
    pub unit: Unit,
    /// Units still pledged (cargo) or the receivable's face, 7dp, > 0 at
    /// pledge; decreases toward zero via `release` / `liquidate`.
    pub quantity: i128,
    pub stage: LotStage,
    pub location: soroban_sdk::Vec<Location>,
    pub control: Control,
    pub docs: soroban_sdk::Vec<Doc>,
    /// Discount applied to `value_per_unit` for a forced sale, in bps (≤ 10_000).
    pub haircut_bps: u32,
    pub mark: soroban_sdk::Vec<Mark>,
}

/// Caller-supplied fields for a new lot; the rest ([`Lot::stage`],
/// [`Lot::control`], [`Lot::docs`], [`Lot::mark`]) are set by `pledge`. See
/// [`Lot`] for why `location` is a 0-or-1-element `Vec`.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PledgeLot {
    pub kind: LotKind,
    pub unit: Unit,
    pub quantity: i128,
    pub location: soroban_sdk::Vec<Location>,
    pub haircut_bps: u32,
}

/// Why collateral is being released back / reduced.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseReason {
    Payment,
    LCAcceptance,
    LOIDischarge,
    Substitution,
    Loss,
    ConsentedSale,
}

/// A forced sale recorded by `liquidate`, keyed by `(loan_id, sale_id)`. The
/// cash is booked separately, by the loan registry's `repay(sale_id)` flow.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sale {
    pub loan_id: u32,
    pub lot_id: u32,
    pub qty: i128,
    pub at: u64,
}
