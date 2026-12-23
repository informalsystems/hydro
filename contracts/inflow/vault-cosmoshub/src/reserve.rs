//! The vault's reserve adapter (APY smoothing). Moved from the submit-deployed-amount guard work
//! (branch `arlai/sda_guard_cosmos`, commits ae2437b1 and a13d7cea), where it was a shared
//! `DeploymentTracking::Reserve` mode. Here it is a separate registry entry, stored only in the Hub
//! vault: its messages are in the shared `interface::inflow_vault` enums, and the Neutron vault
//! refuses them. The adapter keeps its registered allocation and tracking modes, which apply again
//! once it stops being the reserve.
//!
//! `SetReserveAdapter` takes only a `Manual`, `NotTracked` adapter that serves no port. A `Tracked`
//! adapter is switched to `NotTracked` first with `SetAdapterDeploymentTracking`: `MoveReserve`
//! never updates the deployed amount, so funds deposited while the adapter was `Tracked` would be
//! counted twice when they come back.
//!
//! While an adapter is the reserve:
//! - it is not in the pool value (its positions are not counted);
//! - the generic adapter paths (`DepositToAdapter`, `WithdrawFromAdapter`, `MoveAdapterFunds`,
//!   their `InDenom` forms) refuse it, and it can't become `Automated` or be unregistered;
//! - only the control center moves funds in or out, through `MoveReserve`, which never updates
//!   the deployed amount.

use cosmwasm_std::{
    Coin, CosmosMsg, DepsMut, Env, MessageInfo, Response, StdResult, Storage, Uint128, WasmMsg,
};
use interface::{
    inflow_adapter::{serialize_adapter_interface_msg, AdapterInterfaceMsg},
    inflow_vault::{
        AdapterInfo, AllocationMode, Config, DeploymentTracking, ReserveAdapterResponse,
        ReserveMoveDirection,
    },
};
use token_bindings::{TokenFactoryMsg, TokenFactoryQuery};

use crate::{
    contract::{
        convert_base_token_into_deposit_token, query_available_for_deployment,
        validate_address_is_whitelisted,
    },
    error::ContractError,
    state::{ADAPTERS, RESERVE_ADAPTER},
};

pub(crate) fn is_reserve_adapter(storage: &dyn Storage, name: &str) -> StdResult<bool> {
    Ok(RESERVE_ADAPTER.may_load(storage)?.as_deref() == Some(name))
}

/// Refuses any operation through the generic adapter paths on the Reserve adapter.
pub(crate) fn ensure_not_reserve(
    storage: &dyn Storage,
    adapter_info: &AdapterInfo,
) -> Result<(), ContractError> {
    if is_reserve_adapter(storage, &adapter_info.name)? {
        return Err(ContractError::ReserveAdapterRestricted {
            name: adapter_info.name.clone(),
        });
    }
    Ok(())
}

/// Checks that the adapter `name` may become the Reserve adapter: Manual allocation, NotTracked
/// and not serving a port.
fn validate_can_be_reserve(
    storage: &dyn Storage,
    name: &str,
    adapter: &AdapterInfo,
) -> Result<(), ContractError> {
    if !matches!(adapter.allocation_mode, AllocationMode::Manual) {
        return Err(ContractError::ReserveAdapterMustBeManual {
            name: name.to_string(),
        });
    }
    if !matches!(adapter.deployment_tracking, DeploymentTracking::NotTracked) {
        return Err(ContractError::ReserveAdapterMustBeNotTracked {
            name: name.to_string(),
        });
    }
    crate::ports::ensure_not_port_adapter(storage, name)
}

fn find_reserve_adapter(storage: &dyn Storage) -> Result<(String, AdapterInfo), ContractError> {
    let name = RESERVE_ADAPTER
        .may_load(storage)?
        .ok_or(ContractError::NoReserveAdapter)?;
    let info = ADAPTERS
        .may_load(storage, name.clone())?
        .ok_or_else(|| ContractError::AdapterNotFound { name: name.clone() })?;
    Ok((name, info))
}

pub(crate) fn set_reserve_adapter(
    deps: DepsMut<TokenFactoryQuery>,
    info: MessageInfo,
    adapter_name: String,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    validate_address_is_whitelisted(&deps, info.sender.clone())?;
    let adapter = ADAPTERS
        .may_load(deps.storage, adapter_name.clone())?
        .ok_or_else(|| ContractError::AdapterNotFound {
            name: adapter_name.clone(),
        })?;
    validate_can_be_reserve(deps.storage, &adapter_name, &adapter)?;

    // One reserve at a time: changing it takes `ClearReserveAdapter` first.
    if let Some(existing) = RESERVE_ADAPTER.may_load(deps.storage)? {
        return Err(ContractError::ReserveAdapterAlreadyExists { existing });
    }
    RESERVE_ADAPTER.save(deps.storage, &adapter_name)?;

    Ok(Response::new()
        .add_attribute("action", "set_reserve_adapter")
        .add_attribute("sender", info.sender)
        .add_attribute("adapter_name", adapter_name))
}

pub(crate) fn clear_reserve_adapter(
    deps: DepsMut<TokenFactoryQuery>,
    info: MessageInfo,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    validate_address_is_whitelisted(&deps, info.sender.clone())?;
    let previous = RESERVE_ADAPTER
        .may_load(deps.storage)?
        .ok_or(ContractError::NoReserveAdapter)?;
    RESERVE_ADAPTER.remove(deps.storage);

    Ok(Response::new()
        .add_attribute("action", "clear_reserve_adapter")
        .add_attribute("sender", info.sender)
        .add_attribute("adapter_name", previous))
}

pub(crate) fn query_reserve_adapter(storage: &dyn Storage) -> StdResult<ReserveAdapterResponse> {
    Ok(ReserveAdapterResponse {
        adapter_name: RESERVE_ADAPTER.may_load(storage)?,
    })
}

/// Moves funds between the vault and its Reserve adapter. Only the control center may call it.
/// `amount` is in base tokens; the move shrinks to what is available instead of failing.
/// It never sends UpdateDeployedAmount and works while the vault is paused.
pub(crate) fn move_reserve(
    deps: DepsMut<TokenFactoryQuery>,
    env: Env,
    info: MessageInfo,
    config: &Config,
    direction: ReserveMoveDirection,
    amount: Uint128,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    if info.sender != config.control_center_contract {
        return Err(ContractError::Unauthorized);
    }

    let (adapter_name, adapter_info) = find_reserve_adapter(deps.storage)?;

    let requested = convert_base_token_into_deposit_token(&deps.as_ref(), config, amount)?;

    let available = match direction {
        ReserveMoveDirection::ToReserve => query_available_for_deployment(&deps.as_ref(), &env)?,
        ReserveMoveDirection::FromReserve => {
            deps.querier
                .query_balance(adapter_info.address.as_str(), &config.deposit_denom)?
                .amount
        }
    };
    let moved = requested.min(available);

    let mut response = Response::new();
    if !moved.is_zero() {
        let wasm_msg = match direction {
            ReserveMoveDirection::ToReserve => WasmMsg::Execute {
                contract_addr: adapter_info.address.to_string(),
                msg: serialize_adapter_interface_msg(&AdapterInterfaceMsg::Deposit {})?,
                funds: vec![Coin {
                    denom: config.deposit_denom.clone(),
                    amount: moved,
                }],
            },
            ReserveMoveDirection::FromReserve => WasmMsg::Execute {
                contract_addr: adapter_info.address.to_string(),
                msg: serialize_adapter_interface_msg(&AdapterInterfaceMsg::Withdraw {
                    coin: Coin {
                        denom: config.deposit_denom.clone(),
                        amount: moved,
                    },
                })?,
                funds: vec![],
            },
        };
        response = response.add_message(CosmosMsg::Wasm(wasm_msg));
    }

    Ok(response
        .add_attribute("action", "move_reserve")
        .add_attribute("direction", format!("{:?}", direction))
        .add_attribute("adapter", adapter_name)
        .add_attribute("amount_requested", requested)
        .add_attribute("amount_moved", moved))
}
