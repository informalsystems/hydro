//! Port interface: what an Inflow vault calls on the adapter that holds its position in a
//! "port denom" (a denom other than the vault's deposit denom that the vault accepts and pays
//! out, e.g. hATOM in the ATOM vault).
//!
//! A port adapter also implements the standard adapter interface (`standard_action` /
//! `standard_query`, see `inflow_adapter`). The calls below come on top of it, wrapped in
//! `port_action` / `port_query`.
//!
//! Units: `amount` and `held` are in the port denom; `value`, `fee`, `pool_value`,
//! `base_needed` and `base_available` are in the vault's deposit denom.

use cosmwasm_schema::cw_serde;
use cosmwasm_std::{to_json_binary, Binary, Decimal, StdResult, Uint128};
use serde::Serialize;

#[cw_serde]
pub enum PortInterfaceMsg {
    /// Pays `amount` of the port denom to `recipient`. Only the vault (a registered depositor)
    /// may call it. The deposit denom attached is the `base_needed` of the matching
    /// `QuoteExit`; the port uses it to obtain what it doesn't hold. Must fail rather than pay
    /// less than `amount`.
    Release { amount: Uint128, recipient: String },
}

#[cw_serde]
pub enum PortInterfaceQueryMsg {
    /// Value of one unit of the port denom in the deposit denom. The vault uses the same rate
    /// for quotes and for valuing its holdings.
    Rate {},

    /// Value credited for an entry of `amount`, after the port's entry fee.
    /// `held`: the vault's whole holding of the port denom before the entry.
    /// `pool_value`: the vault's value before the entry.
    QuoteEntry {
        amount: Uint128,
        held: Uint128,
        pool_value: Uint128,
    },

    /// Amount of the port denom paid for an exit worth `value`, after the port's exit fee, and
    /// the deposit denom the port needs sent along with `Release` to pay it.
    QuoteExit {
        value: Uint128,
        held: Uint128,
        pool_value: Uint128,
    },

    /// The largest exit the port can pay now when the vault can send at most `base_available`
    /// of the deposit denom along with `Release`.
    MaxExit {
        base_available: Uint128,
        held: Uint128,
        pool_value: Uint128,
    },
}

#[cw_serde]
pub struct PortRateResponse {
    /// The denom `rate` is expressed in; must be the vault's deposit denom.
    pub base_denom: String,
    pub rate: Decimal,
}

#[cw_serde]
pub struct QuoteEntryResponse {
    /// Value credited, after the fee.
    pub value: Uint128,
    /// Entry fee. The vault mints shares for it to `fee_recipient`, at the share price before
    /// the entry, so it doesn't go to whoever holds shares at that moment.
    pub fee: Uint128,
    /// Receives the vault shares minted for `fee`. Nothing is minted to it when `fee` is 0.
    pub fee_recipient: String,
}

#[cw_serde]
pub struct QuoteExitResponse {
    /// Port denom paid to the recipient.
    pub amount: Uint128,
    /// Exit fee, kept by the vault's holders.
    pub fee: Uint128,
    /// Deposit denom to send along with `Release`.
    pub base_needed: Uint128,
}

#[cw_serde]
pub struct MaxExitResponse {
    /// The largest exit value payable now.
    pub value: Uint128,
    /// Port denom paid for it.
    pub amount: Uint128,
    /// Deposit denom to send along with `Release` for it.
    pub base_needed: Uint128,
}

/// Serializes a `PortInterfaceMsg` the way port adapters expect it: `{"port_action": {...}}`.
pub fn serialize_port_interface_msg(msg: &PortInterfaceMsg) -> StdResult<Binary> {
    #[derive(Serialize)]
    struct Wrapper<'a> {
        port_action: &'a PortInterfaceMsg,
    }

    to_json_binary(&Wrapper { port_action: msg })
}

/// Wrapper for querying port adapters: `{"port_query": {...}}`.
#[derive(Serialize)]
pub struct PortInterfaceQuery<'a> {
    pub port_query: &'a PortInterfaceQueryMsg,
}
