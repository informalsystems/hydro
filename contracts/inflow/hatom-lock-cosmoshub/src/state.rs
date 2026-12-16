use cosmwasm_schema::cw_serde;
use cosmwasm_std::{Addr, Timestamp, Uint128};
use cw_storage_plus::{Item, Map};

#[cw_serde]
pub struct Config {
    /// The Hub vault.
    pub vault: Addr,
    /// The port denom deposited through the lock.
    pub denom: String,
    /// The vault's deposit denom, read from the vault at instantiate.
    pub deposit_denom: String,
    /// The vault's shares denom, read from the vault at instantiate.
    pub shares_denom: String,
    /// How long each entry is held, in seconds.
    pub hold_seconds: u64,
}

/// Vault shares held for an owner, from one deposit.
#[cw_serde]
pub struct Entry {
    pub shares: Uint128,
    /// From this time on the entry is matured.
    pub release: Timestamp,
}

/// A deposit waiting for the vault's reply.
#[cw_serde]
pub struct PendingDeposit {
    pub owner: Addr,
    pub amount: Uint128,
    /// The lock's shares balance before the vault deposit.
    pub shares_before: Uint128,
}

pub const CONFIG: Item<Config> = Item::new("config");
pub const NEXT_ENTRY_ID: Item<u64> = Item::new("next_entry_id");
/// (owner, entry id) -> entry. Ids grow with time, so an owner's entries in id order are oldest
/// first. Exits take entries in this order; one that takes matured entries only skips the
/// unmatured ones, so it does not rely on id order matching release order.
pub const ENTRIES: Map<(&Addr, u64), Entry> = Map::new("entries");
pub const PENDING_DEPOSIT: Item<PendingDeposit> = Item::new("pending_deposit");

/// Open entries per owner (held or matured, until exited or claimed).
pub const MAX_ENTRIES_PER_OWNER: usize = 100;
