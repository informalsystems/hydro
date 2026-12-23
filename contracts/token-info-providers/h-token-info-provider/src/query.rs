use crate::state::Config;
use cosmwasm_schema::{cw_serde, QueryResponses};

#[allow(unused_imports)]
use cosmwasm_std::Decimal;

// When compiling for wasm32 platform, compiler doesn't recognize that this type is used in one of the queries.
#[allow(unused_imports)]
use interface::token_info_provider::DenomInfoResponse;

#[derive(QueryResponses)]
#[cw_serde]
pub enum QueryMsg {
    #[returns(ConfigResponse)]
    Config {},

    #[returns(DenomInfoResponse)]
    DenomInfo { round_id: u64 },

    #[returns(Decimal)]
    RatioToBaseToken { denom: String },
}

#[cw_serde]
pub struct ConfigResponse {
    pub config: Config,
}

// Query and response types of the h token contract, shared with the Inflow hATOM port.
pub use interface::h_token::{HTokenQueryMsg, HTokenRateResponse};
