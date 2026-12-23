use cosmwasm_schema::{cw_serde, QueryResponses};
use cosmwasm_std::{Addr, Coin, Decimal, Order, Timestamp, Uint128};

#[cw_serde]
pub struct Config {
    /// Token denom that users can deposit into the vault.
    pub deposit_denom: String,
    /// Denom of the vault shares token that is issued to users when they deposit tokens into the vault.
    pub vault_shares_denom: String,
    /// Address of the Control Center contract.
    pub control_center_contract: Addr,
    /// Address of the token info provider contract used to obtain the ratio of the
    /// deposit token to the base token. If None, then the deposit token is the base token.
    pub token_info_provider_contract: Option<Addr>,
    /// Maximum number of pending withdrawal requests allowed per user.
    pub max_withdrawals_per_user: u64,
}

#[cw_serde]
pub struct WithdrawalQueueInfo {
    // Total shares burned for all withdrawals currently in the withdrawal queue.
    pub total_shares_burned: Uint128,
    // Total amount to be withdrawn for all withdrawal entries currently in the withdrawal queue.
    // Sum of all `amount_to_receive` fields in all withdrawal entries, regardless of whether the
    // funds for payouts have been provided to the smart contract or not.
    pub total_withdrawal_amount: Uint128,
    // Sum of `amount_to_receive` fields of all withdrawal entries from the withdrawal queue
    // for which the funds have not been provided yet.
    pub non_funded_withdrawal_amount: Uint128,
}

#[cw_serde]
pub struct WithdrawalEntry {
    pub id: u64,
    pub initiated_at: Timestamp,
    pub withdrawer: Addr,
    pub shares_burned: Uint128,
    pub amount_to_receive: Uint128,
    pub is_funded: bool,
}
#[cw_serde]
pub struct PayoutEntry {
    pub id: u64,
    pub executed_at: Timestamp,
    pub recipient: Addr,
    pub vault_shares_burned: Uint128,
    pub amount_received: Uint128,
}

/// Controls whether an adapter participates in automated allocation
#[cw_serde]
pub enum AllocationMode {
    /// Adapter is included in automated deposit/withdrawal allocation via calculate_venues_allocation
    Automated,
    /// Adapter is only accessible via manual DepositToAdapter/WithdrawFromAdapter operations
    Manual,
}

/// Controls whether adapter operations update the Control Center's deployed amount
///
/// # Race Condition Warnings
///
/// ## Automated + Tracked (DANGEROUS)
/// Using `Tracked` with `AllocationMode::Automated` creates a race condition:
/// 1. Automated deposits/withdrawals update deployed amount without admin knowledge
/// 2. If a manual `SubmitDeployedAmount` call is in progress, it may overwrite with stale data
/// 3. Result: Deployed amount becomes inaccurate
///
/// **Recommendation**: Use `NotTracked` for automated adapters unless absolutely necessary.
///
/// ## Manual + Tracked
/// When using `Tracked` with `AllocationMode::Manual`:
/// - Ensure no `SubmitDeployedAmount` proposal is pending before manual operations
/// - After manual deposit/withdraw, re-snapshot deployed amount if a proposal was in flight
/// - Otherwise, the proposal will overwrite the auto-updated value with stale data
#[cw_serde]
pub enum DeploymentTracking {
    /// Deposits/withdrawals update Control Center's deployed amount
    /// WARNING: See race condition notes above
    Tracked,
    /// Position is queryable but not included in deployed amount
    /// RECOMMENDED for automated adapters
    NotTracked,
}

/// Information about a registered adapter
#[cw_serde]
pub struct AdapterInfo {
    /// Contract address of the adapter
    pub address: Addr,
    /// Controls whether adapter participates in automated deposit/withdrawal allocation.
    /// When Manual, the adapter is skipped by calculate_venues_allocation.
    /// Admin operations (DepositToAdapter, WithdrawFromAdapter) work regardless of this setting.
    pub allocation_mode: AllocationMode,
    /// Controls whether deposits/withdrawals to/from this adapter update Control Center's deployed amount.
    /// When Tracked, operations call AddToDeployedAmount/SubFromDeployedAmount.
    /// When NotTracked, position is queryable via DepositorPosition but not in deployed amount.
    pub deployment_tracking: DeploymentTracking,
    /// Human-readable name for display purposes
    pub name: String,
    /// Optional description of the adapter and what protocol it integrates with
    pub description: Option<String>,
}

#[cw_serde]
pub enum ExecuteMsg {
    Deposit {
        on_behalf_of: Option<String>,
    },
    Withdraw {
        on_behalf_of: Option<String>,
    },
    CancelWithdrawal {
        withdrawal_ids: Vec<u64>,
    },
    FulfillPendingWithdrawals {
        limit: u64,
    },
    ClaimUnbondedWithdrawals {
        withdrawal_ids: Vec<u64>,
    },
    WithdrawForDeployment {
        amount: Uint128,
    },
    DepositFromDeployment {},
    SetTokenInfoProviderContract {
        address: Option<String>,
    },
    AddToWhitelist {
        address: String,
    },
    RemoveFromWhitelist {
        address: String,
    },
    UpdateConfig {
        config: UpdateConfigData,
    },

    /// Register a new adapter for protocol integrations
    RegisterAdapter {
        name: String,
        address: String,
        description: Option<String>,
        /// Controls whether adapter participates in automated allocation
        allocation_mode: AllocationMode,
        /// Controls whether operations update Control Center's deployed amount
        deployment_tracking: DeploymentTracking,
    },
    /// Unregister an existing adapter
    UnregisterAdapter {
        name: String,
    },
    /// Set adapter's allocation mode (whitelisted only)
    SetAdapterAllocationMode {
        name: String,
        allocation_mode: AllocationMode,
    },
    /// Set adapter's deployment tracking mode (whitelisted only)
    SetAdapterDeploymentTracking {
        name: String,
        deployment_tracking: DeploymentTracking,
    },
    /// Withdraw funds from an adapter to the vault contract (whitelisted only)
    /// Funds stay in contract until withdraw_for_deployment is called
    WithdrawFromAdapter {
        adapter_name: String,
        amount: Uint128,
    },
    /// Deposit funds from vault contract balance to an adapter (whitelisted only)
    /// Used for manual rebalancing between adapters
    DepositToAdapter {
        adapter_name: String,
        amount: Uint128,
    },
    /// Move funds between adapters (whitelisted only)
    /// Allows transferring non-deposit_denom tokens
    /// For deposit_denom: behaves like WithdrawFromAdapter + DepositToAdapter
    /// For non-deposit_denom: requires same DeploymentTracking type
    MoveAdapterFunds {
        from_adapter: String,
        to_adapter: String,
        coin: Coin,
    },

    /// Mints fee shares to a recipient. Only callable by the control center.
    MintFeeShares {
        amount: Uint128,
        recipient: String,
    },

    /// Pause the vault — blocks Deposit, Withdraw, and CancelWithdrawal. Whitelisted only.
    Pause {},
    /// Unpause the vault. Whitelisted only.
    Unpause {},

    /// Swaps the vault's deposit denom (Cosmos Hub vault only, whitelisted only).
    /// Only meaningful for denoms of (basically) the same value, e.g. USDC.noble to
    /// USDC.injective, since vault shares and queued withdrawals are denominated in
    /// raw token units and are not re-priced. Reverts if the vault contract or any
    /// registered adapter still holds the current deposit denom, either as a bank
    /// balance or as a position deployed in the adapter's external protocol. If a
    /// token info provider is configured, it must already support the new denom.
    SwapDepositDenom {
        new_denom: String,
    },

    /// One-time migration: mints vault shares and sends them to a conversion contract.
    /// Guarded by a one-shot flag — reverts if already called.
    /// Only implemented on the Cosmos Hub vault; returns Unauthorized on Neutron.
    MintForMigration {
        shares_to_mint: Uint128,
        /// If set, calls UpdateDeployedAmount on the Control Center with this value.
        deployed_amount: Option<Uint128>,
        conversion_contract: String,
    },

    // ========== Cosmos Hub vault only: ports and reserve adapter ==========
    // The Neutron vault returns an error for the messages below.
    /// Registers a port: deposits and withdrawals in `denom`, through the port adapter `adapter`
    /// (registered, `Manual`, `NotTracked`). Registered with entries and exits disabled; the
    /// vault values its holdings of `denom` at the port's rate from then on. Whitelisted only.
    RegisterPort {
        denom: String,
        adapter: String,
        /// Cap on what the port adapter holds after a user deposit in `denom`, in `denom`.
        max: Uint128,
        /// When set, only this address may deposit `denom`.
        allowed_depositor: Option<String>,
    },
    /// Replaces a port's settings. Entry can't be enabled without an `allowed_depositor`.
    /// Whitelisted only.
    UpdatePort {
        denom: String,
        max: Uint128,
        allowed_depositor: Option<String>,
        entry_enabled: bool,
        exit_enabled: bool,
    },
    /// Removes a port. Refused while the vault or any of its live-valued adapters holds `denom`.
    /// Whitelisted only.
    UnregisterPort {
        denom: String,
    },

    /// Burns the vault shares sent and pays their value in `denom` (a registered port), at once
    /// and in full, or fails. Never queued.
    WithdrawInDenom {
        denom: String,
        on_behalf_of: Option<String>,
    },

    /// `WithdrawForDeployment` for a port denom: sends up to `amount` of the vault's `denom` to
    /// the caller and adds its value to the deployed amount. Whitelisted only.
    WithdrawForDeploymentInDenom {
        denom: String,
        amount: Uint128,
    },
    /// `DepositToAdapter` for a port denom. Whitelisted only.
    DepositToAdapterInDenom {
        adapter_name: String,
        denom: String,
        amount: Uint128,
    },
    /// `WithdrawFromAdapter` for a port denom. Whitelisted only.
    WithdrawFromAdapterInDenom {
        adapter_name: String,
        denom: String,
        amount: Uint128,
    },

    /// Makes `adapter_name` the vault's reserve adapter: excluded from the pool value, refused
    /// by the generic adapter paths, moved only by the control center through `MoveReserve`.
    /// It must be registered, `Manual` and `NotTracked`, and not serve a port: a `Tracked` adapter
    /// is switched with `SetAdapterDeploymentTracking` first, since `MoveReserve` never updates the
    /// deployed amount. Refused while a reserve adapter is set: changing it takes
    /// `ClearReserveAdapter` first. Whitelisted only (the DAO), once
    /// the guarded control center is live.
    SetReserveAdapter {
        adapter_name: String,
    },
    /// The vault has no reserve adapter any more; the adapter goes back to its registered
    /// allocation and tracking modes. Whitelisted only.
    ClearReserveAdapter {},
    /// Moves funds between the vault and its reserve adapter. Only callable by the control
    /// center. `amount` is in base tokens; the move shrinks to what is available. Never
    /// updates the deployed amount; works while the vault is paused.
    MoveReserve {
        direction: ReserveMoveDirection,
        amount: Uint128,
    },
}

#[cw_serde]
pub struct UpdateConfigData {
    pub max_withdrawals_per_user: Option<u64>,
}

#[cw_serde]
#[derive(QueryResponses)]
pub enum QueryMsg {
    #[returns(ConfigResponse)]
    Config {},

    #[returns(PoolInfoResponse)]
    PoolInfo {},

    #[returns(Uint128)]
    SharesEquivalentValue { shares: Uint128 },

    #[returns(Uint128)]
    UserSharesEquivalentValue { address: String },

    /// Returns the number of tokens that are available for deployment,
    /// considering the amount required for any pending withdrawals.
    #[returns(Uint128)]
    AvailableForDeployment {},

    #[returns(WithdrawalQueueInfoResponse)]
    WithdrawalQueueInfo {},

    /// Number of tokens that needs to be provided to the contract in order
    /// to fund all pending withdrawal requests that have not been funded yet.
    #[returns(Uint128)]
    AmountToFundPendingWithdrawals {},

    /// Returns a list of withdrawal request IDs that have been marked as funded
    /// and are ready to be paid out to users, but have not been paid out yet.
    #[returns(FundedWithdrawalRequestsResponse)]
    FundedWithdrawalRequests { limit: u64 },

    /// Returns a list of withdrawal requests made by the given user.
    #[returns(UserWithdrawalRequestsResponse)]
    UserWithdrawalRequests {
        address: String,
        start_from: u32,
        limit: u32,
    },

    /// Returns a list of executed payouts for the given user.
    #[returns(UserPayoutsHistoryResponse)]
    UserPayoutsHistory {
        address: String,
        start_from: u32,
        limit: u32,
        order: Order,
    },

    #[returns(WhitelistResponse)]
    Whitelist {},

    /// Returns the pool info of the Control Center contract.
    #[returns(super::inflow_control_center::PoolInfoResponse)]
    ControlCenterPoolInfo {},

    /// Returns a list of all registered adapters
    #[returns(AdaptersListResponse)]
    ListAdapters {},

    /// Returns information about a specific adapter
    #[returns(AdapterInfoResponse)]
    AdapterInfo { name: String },

    /// Simulates a deposit and returns the number of vault shares that would be
    /// minted for the given amount of the deposit token, without executing it.
    /// Note: this query does not enforce the deposit cap. It will return a share
    /// amount even if the deposit would be rejected due to the cap being reached.
    #[returns(Uint128)]
    DryRunDeposit { amount: Uint128 },

    // ========== Cosmos Hub vault only: ports and reserve adapter ==========
    // The Neutron vault returns an error for the queries below.
    #[returns(PortsResponse)]
    Ports {},

    #[returns(PortInfo)]
    Port { denom: String },

    /// What the vault holds in a port denom and its value at the port's rate.
    #[returns(PortHoldingsResponse)]
    PortHoldings { denom: String },

    /// Simulates a deposit in a port denom (deposit cap and allowed depositor not checked).
    #[returns(DryRunDepositInDenomResponse)]
    DryRunDepositInDenom { denom: String, amount: Uint128 },

    /// Simulates `WithdrawInDenom` for `shares`.
    #[returns(DryRunWithdrawInDenomResponse)]
    DryRunWithdrawInDenom { denom: String, shares: Uint128 },

    /// The largest `WithdrawInDenom` payable now.
    #[returns(MaxWithdrawInDenomResponse)]
    MaxWithdrawInDenom { denom: String },

    /// The vault's reserve adapter, if any.
    #[returns(ReserveAdapterResponse)]
    ReserveAdapter {},
}

#[cw_serde]
pub struct ConfigResponse {
    pub config: Config,
}

#[cw_serde]
pub struct PoolInfoResponse {
    pub shares_issued: Uint128,
    pub balance_base_tokens: Uint128,
    pub adapter_deposits_base_tokens: Uint128,
    pub withdrawal_queue_base_tokens: Uint128,
}

#[cw_serde]
pub struct FundedWithdrawalRequestsResponse {
    pub withdrawal_ids: Vec<u64>,
}

#[cw_serde]
pub struct WithdrawalQueueInfoResponse {
    pub info: WithdrawalQueueInfo,
}

#[cw_serde]
pub struct UserWithdrawalRequestsResponse {
    pub withdrawals: Vec<WithdrawalEntry>,
}

#[cw_serde]
pub struct UserPayoutsHistoryResponse {
    pub payouts: Vec<PayoutEntry>,
}

#[cw_serde]
pub struct WhitelistResponse {
    pub whitelist: Vec<Addr>,
}

#[cw_serde]
pub struct AdaptersListResponse {
    pub adapters: Vec<(String, AdapterInfo)>,
}

#[cw_serde]
pub struct AdapterInfoResponse {
    pub info: AdapterInfo,
}

/// Same JSON as the guarded control center's `ReserveMoveDirection`.
#[cw_serde]
pub enum ReserveMoveDirection {
    ToReserve,
    FromReserve,
}

#[cw_serde]
pub struct ReserveAdapterResponse {
    pub adapter_name: Option<String>,
}

#[cw_serde]
pub struct PortInfo {
    pub denom: String,
    /// Name of the port adapter in the vault's adapters.
    pub adapter: String,
    /// Cap on what the port adapter holds after a user deposit, in `denom`. Operator moves
    /// are not capped.
    pub max: Uint128,
    pub allowed_depositor: Option<Addr>,
    pub entry_enabled: bool,
    pub exit_enabled: bool,
}

#[cw_serde]
pub struct PortsResponse {
    pub ports: Vec<PortInfo>,
}

#[cw_serde]
pub struct PortHoldingsResponse {
    /// Base denom per unit of `denom`.
    pub rate: Decimal,
    /// `denom` in the vault's own balance.
    pub in_vault: Uint128,
    /// `denom` in the vault's live-valued (`NotTracked`) adapters, the port adapter included.
    pub in_adapters: Uint128,
    /// What the port adapter holds (part of `in_adapters`).
    pub in_port: Uint128,
    /// Value of `in_vault + in_adapters`, in the deposit denom, counted in the pool value.
    pub value: Uint128,
}

#[cw_serde]
pub struct DryRunDepositInDenomResponse {
    /// Value credited, in the deposit denom, after the entry fee.
    pub value: Uint128,
    pub fee: Uint128,
    pub shares: Uint128,
}

#[cw_serde]
pub struct DryRunWithdrawInDenomResponse {
    /// Value of the shares, in the deposit denom.
    pub value: Uint128,
    /// `denom` paid.
    pub amount: Uint128,
    pub fee: Uint128,
    /// Deposit denom the vault sends to the port to pay it.
    pub base_needed: Uint128,
    /// Deposit denom the vault can spare for it now; the exit fails above it.
    pub base_available: Uint128,
}

#[cw_serde]
pub struct MaxWithdrawInDenomResponse {
    /// The largest exit value, in the deposit denom.
    pub value: Uint128,
    /// `denom` paid for it.
    pub amount: Uint128,
    /// Shares worth at most `value`.
    pub shares: Uint128,
}
