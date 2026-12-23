use cosmwasm_schema::{cw_serde, QueryResponses};

pub use interface::inflow_adapter::{
    AdapterInterfaceMsg, AdapterInterfaceQueryMsg, AdminsResponse, AllPositionsResponse,
    AvailableAmountResponse, DepositorPositionResponse, DepositorPositionsResponse,
    RegisteredDepositorInfo, RegisteredDepositorsResponse, TimeEstimateResponse,
};
pub use interface::inflow_port::{
    MaxExitResponse, PortInterfaceMsg, PortInterfaceQueryMsg, PortRateResponse, QuoteEntryResponse,
    QuoteExitResponse,
};

use cosmwasm_std::Uint128;

use crate::fee::{FeeCurve, ReferenceLimits};
use crate::state::Config;

#[cw_serde]
pub struct InstantiateMsg {
    /// Admins who can manage the depositor, the admin list and the fee curve.
    pub admins: Vec<String>,
    /// The vault this port serves. At most one depositor: the port's holdings are its position.
    pub depositor: Option<String>,
    /// The hATOM contract. Its denom and bond denom are read from it.
    pub hatom_contract: String,
    pub fee_curve: FeeCurve,
    /// Receives the vault shares minted for each entry fee.
    pub fee_recipient: String,
    /// May update the fee curve's `reference` within `reference_limits`. Optional.
    pub operator: Option<String>,
    pub reference_limits: ReferenceLimits,
}

#[cw_serde]
pub enum ExecuteMsg {
    StandardAction(AdapterInterfaceMsg),
    PortAction(PortInterfaceMsg),
    CustomAction(HatomPortAdapterMsg),
}

#[cw_serde]
pub enum HatomPortAdapterMsg {
    /// Admin only.
    UpdateFeeCurve { fee_curve: FeeCurve },
    /// Admin only.
    UpdateFeeRecipient { fee_recipient: String },
    /// Admin only. Sets, replaces or (with none) clears the operator.
    UpdateOperator { operator: Option<String> },
    /// Admin only.
    UpdateReferenceLimits { reference_limits: ReferenceLimits },
    /// Operator only. Sets the fee curve's `reference`, in the base unit of the bond denom,
    /// within `reference_limits`: at most `max_step` away from the current `reference`, and at
    /// least `min_interval_seconds` after the operator's previous update.
    UpdateReference { reference: Uint128 },
}

#[cw_serde]
#[derive(QueryResponses)]
pub enum QueryMsg {
    /// `config {}` answers a `ConfigResponse`.
    #[returns(cosmwasm_std::Binary)]
    StandardQuery(AdapterInterfaceQueryMsg),
    #[returns(cosmwasm_std::Binary)]
    PortQuery(PortInterfaceQueryMsg),
}

#[cw_serde]
pub struct ConfigResponse {
    pub config: Config,
}

#[cw_serde]
pub struct MigrateMsg {}
