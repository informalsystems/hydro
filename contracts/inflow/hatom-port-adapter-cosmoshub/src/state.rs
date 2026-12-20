use cosmwasm_schema::cw_serde;
use cosmwasm_std::Addr;
use cw_storage_plus::{Item, Map};

use crate::fee::FeeCurve;

#[cw_serde]
pub struct Config {
    pub hatom_contract: Addr,
    /// hATOM's denom, read from the hATOM contract at instantiate.
    pub hatom_denom: String,
    /// hATOM's bond denom (the vault's deposit denom), read from the hATOM contract.
    pub base_denom: String,
    pub fee_curve: FeeCurve,
    /// Receives the vault shares minted for each entry fee (see `QuoteEntryResponse`).
    pub fee_recipient: Addr,
}

/// Depositor information: no capabilities, the registered depositor can withdraw.
#[cw_serde]
pub struct Depositor {
    pub enabled: bool,
}

pub const CONFIG: Item<Config> = Item::new("port_config");

/// List of admin addresses who can manage the adapter
pub const ADMINS: Item<Vec<Addr>> = Item::new("admins");

/// Maps the depositor's address to its enabled status. At most one entry: the vault.
pub const WHITELISTED_DEPOSITORS: Map<Addr, Depositor> = Map::new("whitelisted_depositors");
