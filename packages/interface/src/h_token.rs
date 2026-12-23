//! Messages and responses of the h token (hATOM) contract used by Hydro and Inflow contracts.
//! Only the subset these contracts call; the source of truth is the hatom-contracts repository
//! (`contracts/hatom/src/msg.rs`, `docs/SPEC.md`).

use cosmwasm_schema::{cw_serde, QueryResponses};
use cosmwasm_std::{Decimal, Decimal256, StdError, StdResult, Uint128, Uint256};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[cw_serde]
pub enum HTokenExecuteMsg {
    /// Delegates the bond denom sent and mints h tokens at the rate before it, net of the
    /// imbalance fee or plus the rebate.
    MintFromNative {
        validator: Option<String>,
        recipient: Option<String>,
        max_legs: Option<u32>,
        /// The least h tokens minted to the recipient, else the mint fails.
        min_out: Option<Uint128>,
    },
}

#[cw_serde]
#[derive(QueryResponses)]
pub enum HTokenQueryMsg {
    #[returns(HTokenConfigResponse)]
    Config {},

    /// The contract's state; only `bond_denom` is read here.
    #[returns(HTokenStateResponse)]
    State {},

    /// Just the exchange rate and supply.
    #[returns(HTokenRateResponse)]
    Rate {},

    /// What `MintFromNative` would mint for `amount` of bond denom.
    #[returns(HTokenMintSimulation)]
    SimulateMintNative {
        amount: Uint128,
        validator: Option<String>,
        max_legs: Option<u32>,
    },
}

/// The part of the h token contract's `Config` these contracts read.
// Responses accept unknown fields, so a newer h token contract still parses.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, JsonSchema)]
pub struct HTokenConfigResponse {
    /// The h token's tokenfactory denom.
    pub denom: String,
}

/// The part of the h token contract's `State` these contracts read.
// Responses accept unknown fields, so a newer h token contract still parses.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, JsonSchema)]
pub struct HTokenStateResponse {
    /// The denom the h token is minted from and valued in (e.g. uatom).
    pub bond_denom: String,
}

// Responses accept unknown fields, so a newer h token contract still parses.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, JsonSchema)]
pub struct HTokenRateResponse {
    /// Bond denom per h token.
    pub exchange_rate: Decimal256,
    pub holders_value: Uint256,
    pub supply: Uint128,
}

impl HTokenRateResponse {
    /// The exchange rate (bond denom per h token) as the `Decimal` used by Hydro and Inflow.
    pub fn rate(&self) -> StdResult<Decimal> {
        exchange_rate_to_decimal(self.exchange_rate)
    }
}

/// Converts the h token exchange rate (bond denom per h token) to the `Decimal` type used by
/// Hydro and Inflow.
pub fn exchange_rate_to_decimal(exchange_rate: Decimal256) -> StdResult<Decimal> {
    Decimal::try_from(exchange_rate).map_err(|e| {
        StdError::generic_err(format!(
            "h token exchange rate {exchange_rate} does not fit into Decimal: {e}"
        ))
    })
}

// Responses accept unknown fields, so a newer h token contract still parses.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, JsonSchema)]
pub struct HTokenAllocation {
    pub validator: String,
    pub amount: Uint128,
}

// Responses accept unknown fields, so a newer h token contract still parses.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, JsonSchema)]
pub struct HTokenMintSimulation {
    pub minted: Uint128,
    pub imbalance_fee: Uint128,
    pub imbalance_rebate: Uint128,
    pub allocation: Vec<HTokenAllocation>,
}
