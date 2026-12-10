use cosmwasm_schema::{cw_serde, QueryResponses};
use cosmwasm_std::{Timestamp, Uint128};

use crate::state::Config;

#[cw_serde]
pub struct InstantiateMsg {
    /// The Hub vault. It must have a port for `denom`.
    pub vault: String,
    /// The port denom deposited through the lock.
    pub denom: String,
    /// How long each entry is held, in seconds.
    pub hold_seconds: u64,
}

#[cw_serde]
pub enum ExecuteMsg {
    /// Deposits the port denom sent into the vault for the lock, and holds the shares minted
    /// for the sender as one entry, released `hold_seconds` from now.
    Deposit {},
    /// Exits `shares` of the sender's entries, oldest first. In the port denom: any entries,
    /// held or matured (the vault's `WithdrawInDenom`, paid to the sender). In the vault's
    /// deposit denom: matured entries only (the vault's `Withdraw` on behalf of the sender,
    /// queued by the vault like any withdrawal when it lacks liquidity).
    Withdraw { shares: Uint128, denom: String },
    /// Moves matured shares to the sender's wallet, oldest first; all matured shares when
    /// `shares` is not given.
    Claim { shares: Option<Uint128> },
}

#[cw_serde]
#[derive(QueryResponses)]
pub enum QueryMsg {
    #[returns(Config)]
    Config {},

    /// An owner's vault shares: in the wallet and in the lock.
    #[returns(PositionResponse)]
    Position { owner: String },

    /// An owner's entries, oldest first.
    #[returns(EntriesResponse)]
    Entries {
        owner: String,
        start_after: Option<u64>,
        limit: Option<u32>,
    },
}

#[cw_serde]
pub struct EntryResponse {
    pub id: u64,
    pub shares: Uint128,
    pub release: Timestamp,
    pub matured: bool,
}

#[cw_serde]
pub struct PositionResponse {
    /// Vault shares in the owner's wallet.
    pub wallet_shares: Uint128,
    /// Vault shares in the lock for the owner (`held_shares + matured_shares`).
    pub lock_shares: Uint128,
    /// Shares still held: they exit only through the lock, in the port denom.
    pub held_shares: Uint128,
    /// Shares in matured entries: they exit through the lock in either denom, or are claimed.
    pub matured_shares: Uint128,
    /// Shares redeemable in the vault's deposit denom: `wallet_shares + matured_shares`.
    pub redeemable_in_deposit_denom: Uint128,
    /// The held entries, oldest first, with their release times.
    pub held: Vec<EntryResponse>,
}

#[cw_serde]
pub struct EntriesResponse {
    pub entries: Vec<EntryResponse>,
}

#[cw_serde]
pub struct MigrateMsg {}
