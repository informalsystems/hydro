use cosmwasm_schema::{cw_serde, QueryResponses};
use cosmwasm_std::{Addr, Decimal, Uint128};
use interface::inflow_vault::{ExecuteMsg as BaseExecuteMsg, QueryMsg as BaseQueryMsg};
use serde::{Deserialize, Serialize};

#[cw_serde]
pub struct InstantiateMsg {
    /// The denom of the token that can be deposited into the vault.
    pub deposit_denom: String,
    /// Inflow vault shares token subdenom. Used to derive the full token denom.
    /// E.g. if the subdenom is "hydro_inflow_uatom" then the full denom will be
    /// "factory/{inflow_contract_address}/hydro_inflow_uatom"
    pub subdenom: String,
    /// Additional metadata to be set for the newly created vault shares token.
    pub token_metadata: DenomMetadata,
    /// Address of the Inflow Control Center contract that will manage this sub-vault.
    pub control_center_contract: String,
    /// Address of the token info provider contract used to obtain the ratio of the
    /// deposit token to the base token. If None, then the deposit token is the base token.
    pub token_info_provider_contract: Option<String>,
    /// List of addresses allowed to execute permissioned actions.
    pub whitelist: Vec<String>,
    /// Maximum number of pending withdrawals per single user.
    pub max_withdrawals_per_user: u64,
}

#[cw_serde]
pub struct DenomMetadata {
    /// Number of decimals used for denom unit other than the base one.
    /// E.g. "uatom" as a base denom unit has 0 decimals, and "atom" would have 6.
    pub exponent: u32,
    /// Lowercase moniker to be displayed in clients, example: "atom"
    /// Also used as a denom for the non-base denom unit.
    pub display: String,
    /// Descriptive token name, example: "Cosmos Hub Atom"
    pub name: String,
    /// Even longer description, example: "The native staking token of the Cosmos Hub"
    pub description: String,
    /// Symbol is the token symbol usually shown on exchanges (eg: ATOM). This can be the same as the display.
    pub symbol: String,
    /// URI to a document (on or off-chain) that contains additional information.
    pub uri: Option<String>,
    /// URIHash is a sha256 hash of a document pointed by URI. It's used to verify that the document didn't change.
    pub uri_hash: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub enum ReplyPayload {
    CreateDenom {
        subdenom: String,
        metadata: DenomMetadata,
    },
}

// ========== Hub-only messages ==========
//
// The Hub vault accepts every message of the shared Inflow vault interface (`Base`), plus the
// messages below (`Hub`). The two enums are untagged: a message that parses as a shared one is a
// shared one, so the shared messages' JSON is unchanged. The Neutron vault and the shared types
// are not affected.

#[cw_serde]
#[serde(untagged)]
pub enum ExecuteMsg {
    Base(BaseExecuteMsg),
    Hub(HubExecuteMsg),
}

#[cw_serde]
pub enum HubExecuteMsg {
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
    UnregisterPort { denom: String },

    /// Burns the vault shares sent and pays their value in `denom` (a registered port), at once
    /// and in full, or fails. Never queued.
    WithdrawInDenom {
        denom: String,
        on_behalf_of: Option<String>,
    },

    /// `WithdrawForDeployment` for a port denom: sends up to `amount` of the vault's `denom` to
    /// the caller and adds its value to the deployed amount. Whitelisted only.
    WithdrawForDeploymentInDenom { denom: String, amount: Uint128 },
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
    /// It must be registered and `Manual`, and not serve a port. Refused while a reserve adapter
    /// is set: changing it takes `ClearReserveAdapter` first. Whitelisted only (the DAO), once
    /// the guarded control center is live.
    SetReserveAdapter { adapter_name: String },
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

/// Same JSON as the guarded control center's `ReserveMoveDirection`.
#[cw_serde]
pub enum ReserveMoveDirection {
    ToReserve,
    FromReserve,
}

#[cw_serde]
#[derive(QueryResponses)]
#[serde(untagged)]
#[query_responses(nested)]
pub enum QueryMsg {
    Base(BaseQueryMsg),
    Hub(HubQueryMsg),
}

#[cw_serde]
#[derive(QueryResponses)]
pub enum HubQueryMsg {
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
