//! hATOM lock: the hold on entries in a port denom of the Inflow Hub vault.
//!
//! A user deposits the port denom through the lock; the lock deposits it into the vault on its
//! own behalf and holds the shares minted as one entry for the user, for `hold_seconds`. While
//! an entry is held its shares exit only through the lock, in the port denom. Once matured they
//! exit through the lock in either denom, or are claimed to the user's wallet. The vault
//! accepts the port denom from the lock only (the port's `allowed_depositor`); it knows nothing
//! else about the lock.

#[allow(unused_imports)]
use cosmwasm_std::entry_point;
use cosmwasm_std::{
    to_json_binary, Addr, BankMsg, Binary, Coin, Deps, DepsMut, Env, MessageInfo, Order, Reply,
    Response, StdResult, Storage, SubMsg, Timestamp, Uint128, WasmMsg,
};
use cw2::set_contract_version;
use cw_storage_plus::Bound;
use interface::inflow_vault::{
    ConfigResponse as VaultConfigResponse, ExecuteMsg as VaultExecuteMsg, PortInfo,
    QueryMsg as VaultQueryMsg,
};

use crate::error::ContractError;
use crate::msg::{
    EntriesResponse, EntryResponse, ExecuteMsg, InstantiateMsg, MigrateMsg, PositionResponse,
    QueryMsg,
};
use crate::state::{
    Config, Entry, PendingDeposit, CONFIG, ENTRIES, MAX_ENTRIES_PER_OWNER, NEXT_ENTRY_ID,
    PENDING_DEPOSIT,
};

pub const CONTRACT_NAME: &str = env!("CARGO_PKG_NAME");
pub const CONTRACT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const DEPOSIT_REPLY_ID: u64 = 1;

const DEFAULT_ENTRIES_LIMIT: u32 = 30;
const MAX_ENTRIES_LIMIT: u32 = MAX_ENTRIES_PER_OWNER as u32;

// ========== INSTANTIATE / MIGRATE ==========

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn instantiate(
    deps: DepsMut,
    _env: Env,
    _info: MessageInfo,
    msg: InstantiateMsg,
) -> Result<Response, ContractError> {
    if msg.hold_seconds == 0 {
        return Err(ContractError::InvalidHold {});
    }
    let vault = deps.api.addr_validate(&msg.vault)?;
    let vault_config: VaultConfigResponse = deps
        .querier
        .query_wasm_smart(vault.to_string(), &VaultQueryMsg::Config {})?;
    deps.querier
        .query_wasm_smart::<PortInfo>(
            vault.to_string(),
            &VaultQueryMsg::Port {
                denom: msg.denom.clone(),
            },
        )
        .map_err(|_| ContractError::NoPort {
            denom: msg.denom.clone(),
        })?;

    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;
    let config = Config {
        vault,
        denom: msg.denom,
        deposit_denom: vault_config.config.deposit_denom,
        shares_denom: vault_config.config.vault_shares_denom,
        hold_seconds: msg.hold_seconds,
    };
    CONFIG.save(deps.storage, &config)?;
    NEXT_ENTRY_ID.save(deps.storage, &0)?;

    Ok(Response::new()
        .add_attribute("action", "instantiate")
        .add_attribute("contract_name", CONTRACT_NAME)
        .add_attribute("contract_version", CONTRACT_VERSION)
        .add_attribute("vault", config.vault)
        .add_attribute("denom", config.denom)
        .add_attribute("shares_denom", config.shares_denom)
        .add_attribute("hold_seconds", config.hold_seconds.to_string()))
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn migrate(deps: DepsMut, _env: Env, _msg: MigrateMsg) -> Result<Response, ContractError> {
    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;
    Ok(Response::new().add_attribute("action", "migrate"))
}

// ========== EXECUTE ==========

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn execute(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    msg: ExecuteMsg,
) -> Result<Response, ContractError> {
    let config = CONFIG.load(deps.storage)?;
    match msg {
        ExecuteMsg::Deposit {} => deposit(deps, env, info, &config),
        ExecuteMsg::Withdraw { shares, denom } => withdraw(deps, env, info, &config, shares, denom),
        ExecuteMsg::Claim { shares } => claim(deps, env, info, &config, shares),
    }
}

fn deposit(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: &Config,
) -> Result<Response, ContractError> {
    let amount = cw_utils::must_pay(&info, &config.denom)?;
    if open_entries(deps.storage, &info.sender)? >= MAX_ENTRIES_PER_OWNER {
        return Err(ContractError::TooManyEntries {
            max: MAX_ENTRIES_PER_OWNER,
        });
    }

    let shares_before = deps
        .querier
        .query_balance(env.contract.address.as_str(), &config.shares_denom)?
        .amount;
    PENDING_DEPOSIT.save(
        deps.storage,
        &PendingDeposit {
            owner: info.sender,
            amount,
            shares_before,
        },
    )?;

    let vault_deposit = WasmMsg::Execute {
        contract_addr: config.vault.to_string(),
        msg: to_json_binary(&VaultExecuteMsg::Deposit {
            on_behalf_of: Some(env.contract.address.to_string()),
        })?,
        funds: vec![Coin::new(amount, config.denom.clone())],
    };
    Ok(Response::new().add_submessage(SubMsg::reply_on_success(vault_deposit, DEPOSIT_REPLY_ID)))
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn reply(deps: DepsMut, env: Env, msg: Reply) -> Result<Response, ContractError> {
    if msg.id != DEPOSIT_REPLY_ID {
        return Err(ContractError::UnknownReply { id: msg.id });
    }
    let config = CONFIG.load(deps.storage)?;
    let pending = PENDING_DEPOSIT.load(deps.storage)?;
    PENDING_DEPOSIT.remove(deps.storage);

    let shares_after = deps
        .querier
        .query_balance(env.contract.address.as_str(), &config.shares_denom)?
        .amount;
    let shares = shares_after.checked_sub(pending.shares_before)?;
    if shares.is_zero() {
        return Err(ContractError::NoSharesMinted {});
    }

    let id = NEXT_ENTRY_ID.load(deps.storage)?;
    NEXT_ENTRY_ID.save(deps.storage, &(id + 1))?;
    let release = env.block.time.plus_seconds(config.hold_seconds);
    ENTRIES.save(
        deps.storage,
        (&pending.owner, id),
        &Entry { shares, release },
    )?;

    Ok(Response::new()
        .add_attribute("action", "lock_deposit")
        .add_attribute("owner", pending.owner)
        .add_attribute("entry_id", id.to_string())
        .add_attribute("denom", config.denom)
        .add_attribute("amount", pending.amount)
        .add_attribute("shares", shares)
        .add_attribute("release", release.seconds().to_string()))
}

fn withdraw(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: &Config,
    shares: Uint128,
    denom: String,
) -> Result<Response, ContractError> {
    cw_utils::nonpayable(&info)?;
    if shares.is_zero() {
        return Err(ContractError::ZeroAmount {});
    }
    let owner = info.sender;

    let vault_msg = if denom == config.denom {
        VaultExecuteMsg::WithdrawInDenom {
            denom: denom.clone(),
            on_behalf_of: Some(owner.to_string()),
        }
    } else if denom == config.deposit_denom {
        VaultExecuteMsg::Withdraw {
            on_behalf_of: Some(owner.to_string()),
        }
    } else {
        return Err(ContractError::InvalidDenom {
            denom: config.denom.clone(),
            deposit_denom: config.deposit_denom.clone(),
            requested: denom,
        });
    };
    // Only matured entries exit in the deposit denom.
    let matured_only = denom == config.deposit_denom;
    // The entries are decremented before the vault call. This is safe: the vault message has no
    // reply, so if it fails the whole transaction reverts, the decrement included.
    let consumed = consume(deps.storage, &owner, shares, env.block.time, matured_only)?;

    Ok(Response::new()
        .add_message(WasmMsg::Execute {
            contract_addr: config.vault.to_string(),
            msg: to_json_binary(&vault_msg)?,
            funds: vec![Coin::new(shares, config.shares_denom.clone())],
        })
        .add_attribute("action", "lock_withdraw")
        .add_attribute("owner", owner)
        .add_attribute("denom", denom)
        .add_attribute("shares", shares)
        .add_attribute("entry_ids", join_ids(&consumed)))
}

fn claim(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: &Config,
    shares: Option<Uint128>,
) -> Result<Response, ContractError> {
    cw_utils::nonpayable(&info)?;
    let owner = info.sender;
    let shares = match shares {
        Some(shares) => shares,
        None => available(deps.storage, &owner, env.block.time, true)?,
    };
    if shares.is_zero() {
        return Err(ContractError::ZeroAmount {});
    }
    let consumed = consume(deps.storage, &owner, shares, env.block.time, true)?;

    Ok(Response::new()
        .add_message(BankMsg::Send {
            to_address: owner.to_string(),
            amount: vec![Coin::new(shares, config.shares_denom.clone())],
        })
        .add_attribute("action", "lock_claim")
        .add_attribute("owner", owner)
        .add_attribute("shares", shares)
        .add_attribute("entry_ids", join_ids(&consumed)))
}

// ========== ENTRIES ==========

fn is_matured(entry: &Entry, now: Timestamp) -> bool {
    entry.release <= now
}

fn open_entries(storage: &dyn Storage, owner: &Addr) -> StdResult<usize> {
    Ok(ENTRIES
        .prefix(owner)
        .keys_raw(storage, None, None, Order::Ascending)
        .take(MAX_ENTRIES_PER_OWNER)
        .count())
}

fn owner_entries(storage: &dyn Storage, owner: &Addr) -> StdResult<Vec<(u64, Entry)>> {
    ENTRIES
        .prefix(owner)
        .range(storage, None, None, Order::Ascending)
        .collect()
}

/// Shares in the owner's entries: matured ones only, or all of them.
fn available(
    storage: &dyn Storage,
    owner: &Addr,
    now: Timestamp,
    matured_only: bool,
) -> Result<Uint128, ContractError> {
    let mut total = Uint128::zero();
    for (_, entry) in owner_entries(storage, owner)? {
        if !matured_only || is_matured(&entry, now) {
            total = total.checked_add(entry.shares)?;
        }
    }
    Ok(total)
}

/// Takes `shares` from the owner's entries in id order, oldest first. With `matured_only`,
/// unmatured entries are skipped wherever they are in that order. An entry taken in full is
/// removed; the last one taken keeps its release time with what is left. Fails, taking nothing
/// (the transaction reverts), if the entries hold less than `shares`. Returns the ids taken from.
fn consume(
    storage: &mut dyn Storage,
    owner: &Addr,
    shares: Uint128,
    now: Timestamp,
    matured_only: bool,
) -> Result<Vec<u64>, ContractError> {
    let available = available(storage, owner, now, matured_only)?;
    if available < shares {
        return Err(ContractError::InsufficientShares {
            requested: shares,
            available,
        });
    }

    let mut remaining = shares;
    let mut consumed = vec![];
    for (id, mut entry) in owner_entries(storage, owner)? {
        if remaining.is_zero() {
            break;
        }
        if matured_only && !is_matured(&entry, now) {
            continue;
        }
        let taken = remaining.min(entry.shares);
        remaining -= taken;
        entry.shares -= taken;
        if entry.shares.is_zero() {
            ENTRIES.remove(storage, (owner, id));
        } else {
            ENTRIES.save(storage, (owner, id), &entry)?;
        }
        consumed.push(id);
    }
    if !remaining.is_zero() {
        return Err(ContractError::InsufficientShares {
            requested: shares,
            available: shares.checked_sub(remaining)?,
        });
    }
    Ok(consumed)
}

fn join_ids(ids: &[u64]) -> String {
    ids.iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

// ========== QUERY ==========

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn query(deps: Deps, env: Env, msg: QueryMsg) -> StdResult<Binary> {
    match msg {
        QueryMsg::Config {} => to_json_binary(&CONFIG.load(deps.storage)?),
        QueryMsg::Position { owner } => to_json_binary(&query_position(deps, env, owner)?),
        QueryMsg::Entries {
            owner,
            start_after,
            limit,
        } => to_json_binary(&query_entries(deps, env, owner, start_after, limit)?),
    }
}

fn entry_response(id: u64, entry: Entry, now: Timestamp) -> EntryResponse {
    EntryResponse {
        id,
        matured: is_matured(&entry, now),
        shares: entry.shares,
        release: entry.release,
    }
}

fn query_position(deps: Deps, env: Env, owner: String) -> StdResult<PositionResponse> {
    let owner = deps.api.addr_validate(&owner)?;
    let now = env.block.time;

    let mut held_shares = Uint128::zero();
    let mut matured_shares = Uint128::zero();
    let mut held = vec![];
    for (id, entry) in owner_entries(deps.storage, &owner)? {
        if is_matured(&entry, now) {
            matured_shares = matured_shares.checked_add(entry.shares)?;
        } else {
            held_shares = held_shares.checked_add(entry.shares)?;
            held.push(entry_response(id, entry, now));
        }
    }

    Ok(PositionResponse {
        lock_shares: held_shares.checked_add(matured_shares)?,
        held_shares,
        matured_shares,
        held,
    })
}

fn query_entries(
    deps: Deps,
    env: Env,
    owner: String,
    start_after: Option<u64>,
    limit: Option<u32>,
) -> StdResult<EntriesResponse> {
    let owner = deps.api.addr_validate(&owner)?;
    let limit = limit
        .unwrap_or(DEFAULT_ENTRIES_LIMIT)
        .min(MAX_ENTRIES_LIMIT) as usize;
    let entries = ENTRIES
        .prefix(&owner)
        .range(
            deps.storage,
            start_after.map(Bound::exclusive),
            None,
            Order::Ascending,
        )
        .take(limit)
        .map(|item| item.map(|(id, entry)| entry_response(id, entry, env.block.time)))
        .collect::<StdResult<Vec<_>>>()?;
    Ok(EntriesResponse { entries })
}
