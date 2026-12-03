use cosmwasm_schema::cw_serde;
use cosmwasm_std::Addr;
use cw_storage_plus::Item;

use crate::fee::FeeCurve;

#[cw_serde]
pub struct Config {
    pub hatom_contract: Addr,
    /// hATOM's denom, read from the hATOM contract at instantiate.
    pub hatom_denom: String,
    /// hATOM's bond denom (the vault's deposit denom), read from the hATOM contract.
    pub base_denom: String,
    pub fee_curve: FeeCurve,
}

pub const CONFIG: Item<Config> = Item::new("port_config");
