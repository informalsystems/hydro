//! Ports: denoms other than the deposit denom that the vault accepts and pays out, each through
//! its port adapter (`interface::inflow_port`), valued at the port's rate.
//!
//! "Valued denoms" are the deposit denom (rate 1) and the registered port denoms. Every vault
//! path that moves a valued denom (deposits, withdrawals, deployment, adapter moves) values it
//! the same way: `amount × rate` in the deposit denom, then converted to base tokens like the
//! deposit denom itself.
//!
//! When a port's live rate fails, only that port's entries, exits and deployment paths stop:
//! the pool value (and so the deposit denom's own paths) uses the port's last good rate, stored
//! by every execute path that reads the rate.

use cosmwasm_std::{
    Addr, Coin, CosmosMsg, Decimal, Deps, DepsMut, Env, MessageInfo, Order, Response, StdError,
    StdResult, Storage, Uint128, WasmMsg,
};
use interface::{
    inflow_adapter::{
        AdapterInterfaceQuery, AdapterInterfaceQueryMsg, AvailableAmountResponse,
        DepositorPositionResponse,
    },
    inflow_control_center::DeploymentDirection,
    inflow_port::{
        serialize_port_interface_msg, MaxExitResponse, PortInterfaceMsg, PortInterfaceQuery,
        PortInterfaceQueryMsg, PortRateResponse, QuoteEntryResponse, QuoteExitResponse,
    },
    inflow_vault::{
        AdapterInfo, AllocationMode, Config, DeploymentTracking, DryRunDepositInDenomResponse,
        DryRunWithdrawInDenomResponse, ExecuteMsg, MaxWithdrawInDenomResponse,
        PortHoldingsResponse, PortInfo, PortsResponse,
    },
};
use token_bindings::{TokenFactoryMsg, TokenFactoryQuery};

use crate::{
    contract::{
        build_update_deployed_amount_msg, calculate_number_of_shares_to_mint,
        convert_base_token_into_deposit_token, convert_deposit_token_into_base_token,
        get_balance_available_for_pending_withdrawals, get_control_center_pool_info,
        get_deposit_cap, query_shares_equivalent_value, validate_address_is_whitelisted,
        verify_not_paused,
    },
    error::{new_generic_error, ContractError},
    state::{load_withdrawal_queue_info, ADAPTERS, PORTS, PORT_RATES},
};

// ========== QUERIES ==========

pub(crate) fn query_ports(deps: &Deps<TokenFactoryQuery>) -> StdResult<PortsResponse> {
    Ok(PortsResponse {
        ports: PORTS
            .range(deps.storage, None, None, Order::Ascending)
            .map(|entry| entry.map(|(_, port)| port))
            .collect::<StdResult<Vec<_>>>()?,
    })
}

pub(crate) fn query_port_holdings(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    config: &Config,
    denom: String,
) -> StdResult<PortHoldingsResponse> {
    let port = load_port(deps.storage, &denom)?;
    let holdings = holdings(deps, env, &port)?;
    let rate = valuation_rate(deps, config, &port)?;
    Ok(PortHoldingsResponse {
        rate,
        in_vault: holdings.in_vault,
        in_adapters: holdings.in_adapters,
        in_port: holdings.in_port,
        value: holdings.total()?.mul_floor(rate),
    })
}

// ========== VALUED DENOMS ==========

pub(crate) fn load_port(storage: &dyn Storage, denom: &str) -> StdResult<PortInfo> {
    PORTS
        .may_load(storage, denom.to_string())?
        .ok_or_else(|| StdError::generic_err(format!("No port registered for denom {denom}")))
}

fn load_port_or_err(storage: &dyn Storage, denom: &str) -> Result<PortInfo, ContractError> {
    PORTS
        .may_load(storage, denom.to_string())?
        .ok_or_else(|| ContractError::NoPort {
            denom: denom.to_string(),
        })
}

/// The deposit denom or a registered port denom; anything else is refused.
pub(crate) fn ensure_valued_denom(
    storage: &dyn Storage,
    config: &Config,
    denom: &str,
) -> Result<(), ContractError> {
    if denom == config.deposit_denom || PORTS.has(storage, denom.to_string()) {
        return Ok(());
    }
    Err(ContractError::NoPort {
        denom: denom.to_string(),
    })
}

/// Value of `amount` of a valued denom, in the deposit denom (rounded down).
pub(crate) fn value_in_deposit_denom(
    deps: &Deps<TokenFactoryQuery>,
    config: &Config,
    denom: &str,
    amount: Uint128,
) -> StdResult<Uint128> {
    if denom == config.deposit_denom {
        return Ok(amount);
    }
    let port = load_port(deps.storage, denom)?;
    Ok(amount.mul_floor(port_rate(deps, config, &port)?))
}

/// Value of `amount` of a valued denom, in base tokens.
pub(crate) fn value_in_base_tokens(
    deps: &Deps<TokenFactoryQuery>,
    config: &Config,
    denom: &str,
    amount: Uint128,
) -> StdResult<Uint128> {
    let value = value_in_deposit_denom(deps, config, denom, amount)?;
    convert_deposit_token_into_base_token(deps, config, value)
}

fn port_adapter(storage: &dyn Storage, port: &PortInfo) -> StdResult<AdapterInfo> {
    ADAPTERS
        .may_load(storage, port.adapter.clone())?
        .ok_or_else(|| StdError::generic_err(format!("Adapter not found: {}", port.adapter)))
}

/// The port's live rate: deposit denom per unit of the port denom. Fails if the port prices in
/// another denom than the vault's deposit denom. Entries, exits and deployment paths in the
/// port denom use it, so they stop while it fails.
pub(crate) fn port_rate(
    deps: &Deps<TokenFactoryQuery>,
    config: &Config,
    port: &PortInfo,
) -> StdResult<Decimal> {
    let adapter = port_adapter(deps.storage, port)?;
    let response = query_port_rate(deps, &adapter.address)?;
    if response.base_denom != config.deposit_denom {
        return Err(StdError::generic_err(format!(
            "port adapter {} prices in {}, the vault's deposit denom is {}",
            port.adapter, response.base_denom, config.deposit_denom
        )));
    }
    Ok(response.rate)
}

/// The rate the vault values its holdings of the port denom at (`PoolInfo`, and through it the
/// deposit denom's own paths): the live rate, or the last good one if the live rate fails.
/// Fails only if both are missing.
pub(crate) fn valuation_rate(
    deps: &Deps<TokenFactoryQuery>,
    config: &Config,
    port: &PortInfo,
) -> StdResult<Decimal> {
    match port_rate(deps, config, port) {
        Ok(rate) => Ok(rate),
        Err(live) => PORT_RATES
            .may_load(deps.storage, port.denom.clone())?
            .ok_or_else(|| {
                StdError::generic_err(format!(
                    "port {}: no rate (live: {live}; none stored)",
                    port.denom
                ))
            }),
    }
}

/// Execute messages whose path values a port denom: their execution stores the ports' live
/// rates (see `record_port_rates`).
pub(crate) fn reads_port_rates(msg: &ExecuteMsg) -> bool {
    matches!(
        msg,
        ExecuteMsg::Deposit { .. }
            | ExecuteMsg::Withdraw { .. }
            | ExecuteMsg::CancelWithdrawal { .. }
            | ExecuteMsg::WithdrawInDenom { .. }
            | ExecuteMsg::DepositFromDeployment {}
            | ExecuteMsg::WithdrawForDeploymentInDenom { .. }
            | ExecuteMsg::DepositToAdapterInDenom { .. }
            | ExecuteMsg::WithdrawFromAdapterInDenom { .. }
            | ExecuteMsg::MoveAdapterFunds { .. }
    )
}

/// Stores every port's live rate that answers, as its last good rate. A port whose rate fails
/// keeps the one stored. Queries can't write, so this runs in execute paths only. No query
/// when no port is registered.
pub(crate) fn record_port_rates(
    deps: &mut DepsMut<TokenFactoryQuery>,
    config: &Config,
) -> StdResult<()> {
    let ports = PORTS
        .range(deps.storage, None, None, Order::Ascending)
        .map(|entry| entry.map(|(_, port)| port))
        .collect::<StdResult<Vec<_>>>()?;
    for port in ports {
        let Ok(rate) = port_rate(&deps.as_ref(), config, &port) else {
            continue;
        };
        if PORT_RATES.may_load(deps.storage, port.denom.clone())? != Some(rate) {
            PORT_RATES.save(deps.storage, port.denom, &rate)?;
        }
    }
    Ok(())
}

fn query_port_rate(deps: &Deps<TokenFactoryQuery>, adapter: &Addr) -> StdResult<PortRateResponse> {
    deps.querier.query_wasm_smart(
        adapter.to_string(),
        &PortInterfaceQuery {
            port_query: &PortInterfaceQueryMsg::Rate {},
        },
    )
}

fn query_port<T: serde::de::DeserializeOwned>(
    deps: &Deps<TokenFactoryQuery>,
    adapter: &Addr,
    msg: PortInterfaceQueryMsg,
) -> StdResult<T> {
    deps.querier.query_wasm_smart(
        adapter.to_string(),
        &PortInterfaceQuery { port_query: &msg },
    )
}

pub(crate) struct Holdings {
    /// In the vault's own balance.
    pub in_vault: Uint128,
    /// In the vault's NotTracked adapters (the port adapter included).
    pub in_adapters: Uint128,
    /// In the port adapter.
    pub in_port: Uint128,
}

impl Holdings {
    pub fn total(&self) -> StdResult<Uint128> {
        Ok(self.in_vault.checked_add(self.in_adapters)?)
    }
}

/// What the vault holds in a port denom, outside the deployed amount: its own balance and its
/// NotTracked adapters' positions. Tracked adapters are counted in the deployed amount. The port
/// adapter's position is its bank balance of the denom, read here (what its `DepositorPosition`
/// answers for its single depositor), so a failing or changed answer from the port adapter
/// can't freeze or lower the valuation. Any other failing query fails (never a silently lower
/// value).
pub(crate) fn holdings(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    port: &PortInfo,
) -> StdResult<Holdings> {
    let in_vault = deps
        .querier
        .query_balance(env.contract.address.as_str(), &port.denom)?
        .amount;
    let mut in_adapters = Uint128::zero();
    let mut in_port = Uint128::zero();
    for entry in ADAPTERS.range(deps.storage, None, None, Order::Ascending) {
        let (name, adapter) = entry?;
        if !matches!(adapter.deployment_tracking, DeploymentTracking::NotTracked) {
            continue;
        }
        if crate::reserve::is_reserve_adapter(deps.storage, &name)? {
            continue;
        }
        if name == port.adapter {
            in_port = deps
                .querier
                .query_balance(adapter.address.as_str(), &port.denom)?
                .amount;
            in_adapters = in_adapters.checked_add(in_port)?;
            continue;
        }
        let position: DepositorPositionResponse = deps
            .querier
            .query_wasm_smart(
                adapter.address.to_string(),
                &AdapterInterfaceQuery {
                    standard_query: &AdapterInterfaceQueryMsg::DepositorPosition {
                        depositor_address: env.contract.address.to_string(),
                        denom: port.denom.clone(),
                    },
                },
            )
            .map_err(|e| {
                StdError::generic_err(format!(
                    "failed to query the {} position of adapter {name}: {e}",
                    port.denom
                ))
            })?;
        in_adapters = in_adapters.checked_add(position.amount)?;
    }
    Ok(Holdings {
        in_vault,
        in_adapters,
        in_port,
    })
}

/// Value of everything the vault holds in port denoms (outside the deployed amount), in the
/// deposit denom, at each port's valuation rate (live, else the last good one). Zero, with no
/// query, when no port is registered; a port holding nothing adds zero without reading a rate.
pub(crate) fn total_ports_value(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    config: &Config,
) -> StdResult<Uint128> {
    let mut total = Uint128::zero();
    for entry in PORTS.range(deps.storage, None, None, Order::Ascending) {
        let (_, port) = entry?;
        let units = holdings(deps, env, &port)?.total()?;
        if units.is_zero() {
            continue;
        }
        total = total.checked_add(units.mul_floor(valuation_rate(deps, config, &port)?))?;
    }
    Ok(total)
}

/// For deposits of a port denom into an adapter: its `AvailableForDeposit` must cover them.
pub(crate) fn ensure_adapter_accepts(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    adapter: &AdapterInfo,
    denom: &str,
    amount: Uint128,
) -> Result<(), ContractError> {
    let available: AvailableAmountResponse = deps.querier.query_wasm_smart(
        adapter.address.to_string(),
        &AdapterInterfaceQuery {
            standard_query: &AdapterInterfaceQueryMsg::AvailableForDeposit {
                depositor_address: env.contract.address.to_string(),
                denom: denom.to_string(),
            },
        },
    )?;
    if available.amount < amount {
        return Err(ContractError::AdapterDepositCapacity {
            adapter: adapter.name.clone(),
            denom: denom.to_string(),
            available: available.amount,
            required: amount,
        });
    }
    Ok(())
}

/// A port adapter must stay registered, `Manual` and `NotTracked` while its port exists.
pub(crate) fn ensure_not_port_adapter(
    storage: &dyn Storage,
    adapter_name: &str,
) -> Result<(), ContractError> {
    for entry in PORTS.range(storage, None, None, Order::Ascending) {
        let (denom, port) = entry?;
        if port.adapter == adapter_name {
            return Err(ContractError::AdapterUsedByPort {
                adapter: adapter_name.to_string(),
                denom,
            });
        }
    }
    Ok(())
}

// ========== REGISTRY ==========

pub(crate) fn register_port(
    deps: DepsMut<TokenFactoryQuery>,
    info: MessageInfo,
    config: &Config,
    denom: String,
    adapter_name: String,
    max: Uint128,
    allowed_depositor: Option<String>,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    validate_address_is_whitelisted(&deps, info.sender.clone())?;

    let invalid = |reason: &str| ContractError::InvalidPortDenom {
        denom: denom.clone(),
        reason: reason.to_string(),
    };
    if denom.is_empty() {
        return Err(invalid("empty"));
    }
    if denom == config.deposit_denom {
        return Err(invalid("it is the deposit denom"));
    }
    if denom == config.vault_shares_denom {
        return Err(invalid("it is the vault shares denom"));
    }
    if PORTS.has(deps.storage, denom.clone()) {
        return Err(ContractError::PortAlreadyExists { denom });
    }
    ensure_not_port_adapter(deps.storage, &adapter_name)?;
    if crate::reserve::is_reserve_adapter(deps.storage, &adapter_name)? {
        return Err(ContractError::ReserveAdapterRestricted { name: adapter_name });
    }

    let adapter = ADAPTERS
        .may_load(deps.storage, adapter_name.clone())?
        .ok_or_else(|| ContractError::AdapterNotFound {
            name: adapter_name.clone(),
        })?;
    if !matches!(adapter.allocation_mode, AllocationMode::Manual)
        || !matches!(adapter.deployment_tracking, DeploymentTracking::NotTracked)
    {
        return Err(ContractError::PortAdapterMode {
            adapter: adapter_name,
        });
    }

    let rate = query_port_rate(&deps.as_ref(), &adapter.address)
        .map_err(|e| new_generic_error(format!("port adapter {adapter_name}: {e}")))?;
    if rate.base_denom != config.deposit_denom {
        return Err(ContractError::PortBaseDenomMismatch {
            adapter: adapter_name,
            port_base_denom: rate.base_denom,
            deposit_denom: config.deposit_denom.clone(),
        });
    }

    let allowed_depositor = allowed_depositor
        .map(|address| deps.api.addr_validate(&address))
        .transpose()?;

    let port = PortInfo {
        denom: denom.clone(),
        adapter: adapter_name,
        max,
        allowed_depositor,
        entry_enabled: false,
        exit_enabled: false,
    };
    PORTS.save(deps.storage, denom.clone(), &port)?;
    // The first last good rate: the port is valued from now on.
    PORT_RATES.save(deps.storage, denom, &rate.rate)?;

    Ok(port_attributes(
        Response::new()
            .add_attribute("action", "register_port")
            .add_attribute("sender", info.sender)
            .add_attribute("rate", rate.rate.to_string()),
        &port,
    ))
}

pub(crate) fn update_port(
    deps: DepsMut<TokenFactoryQuery>,
    info: MessageInfo,
    denom: String,
    max: Uint128,
    allowed_depositor: Option<String>,
    entry_enabled: bool,
    exit_enabled: bool,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    validate_address_is_whitelisted(&deps, info.sender.clone())?;
    let mut port = load_port_or_err(deps.storage, &denom)?;
    // Entries in a port denom go through one contract (for hATOM, the lock that holds them).
    if entry_enabled && allowed_depositor.is_none() {
        return Err(ContractError::PortEntryWithoutDepositor { denom });
    }

    port.max = max;
    port.allowed_depositor = allowed_depositor
        .map(|address| deps.api.addr_validate(&address))
        .transpose()?;
    port.entry_enabled = entry_enabled;
    port.exit_enabled = exit_enabled;
    PORTS.save(deps.storage, denom, &port)?;

    Ok(port_attributes(
        Response::new()
            .add_attribute("action", "update_port")
            .add_attribute("sender", info.sender),
        &port,
    ))
}

pub(crate) fn unregister_port(
    deps: DepsMut<TokenFactoryQuery>,
    env: Env,
    info: MessageInfo,
    denom: String,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    validate_address_is_whitelisted(&deps, info.sender.clone())?;
    let port = load_port_or_err(deps.storage, &denom)?;

    let held = holdings(&deps.as_ref(), &env, &port)?.total()?;
    if !held.is_zero() {
        return Err(ContractError::PortDenomStillHeld {
            denom,
            amount: held,
        });
    }
    PORTS.remove(deps.storage, denom.clone());
    PORT_RATES.remove(deps.storage, denom.clone());

    Ok(Response::new()
        .add_attribute("action", "unregister_port")
        .add_attribute("sender", info.sender)
        .add_attribute("denom", denom)
        .add_attribute("adapter", port.adapter))
}

fn port_attributes(
    response: Response<TokenFactoryMsg>,
    port: &PortInfo,
) -> Response<TokenFactoryMsg> {
    response
        .add_attribute("denom", port.denom.clone())
        .add_attribute("adapter", port.adapter.clone())
        .add_attribute("max", port.max)
        .add_attribute(
            "allowed_depositor",
            port.allowed_depositor
                .as_ref()
                .map(|a| a.to_string())
                .unwrap_or_default(),
        )
        .add_attribute("entry_enabled", port.entry_enabled.to_string())
        .add_attribute("exit_enabled", port.exit_enabled.to_string())
}

// ========== DEPOSIT ==========

struct EntryQuote {
    /// The port's quote: value credited (deposit denom), fee and fee recipient.
    quote: QuoteEntryResponse,
    /// Shares for the entrant, worth `quote.value`.
    shares: Uint128,
    /// Shares for the fee recipient, worth `quote.fee`.
    fee_shares: Uint128,
    fee_recipient: Addr,
}

/// Prices an entry of `amount` of the port denom. `pool_value_base` and `held` are taken
/// before the entry (the caller removes the tokens already received).
///
/// The entrant gets shares for the value net of the fee and the fee recipient shares for the
/// fee, both at the share price before the entry and rounded down, while the pool gains the
/// whole entry: the share price never falls on an entry, and the fee doesn't go to whoever
/// holds shares at that moment (audit M-1). The rounding remainder, under one share each,
/// stays with the holders.
fn price_entry(
    deps: &Deps<TokenFactoryQuery>,
    config: &Config,
    port: &PortInfo,
    amount: Uint128,
    held: Uint128,
    pool_value_base: Uint128,
    total_shares_issued: Uint128,
) -> Result<EntryQuote, ContractError> {
    let adapter = port_adapter(deps.storage, port)?;
    let pool_value = convert_base_token_into_deposit_token(deps, config, pool_value_base)?;
    let quote: QuoteEntryResponse = query_port(
        deps,
        &adapter.address,
        PortInterfaceQueryMsg::QuoteEntry {
            amount,
            held,
            pool_value,
        },
    )?;
    if quote.value.is_zero() {
        return Err(new_generic_error("deposit is worth zero"));
    }
    let fee_recipient = deps.api.addr_validate(&quote.fee_recipient)?;
    // Shares for `value` (deposit denom) at the share price before the entry.
    // `calculate_number_of_shares_to_mint` takes the pool value with the deposit included.
    let shares_at_pre_entry_price = |value: Uint128| -> Result<Uint128, ContractError> {
        let value_base = convert_deposit_token_into_base_token(deps, config, value)?;
        let pool_with_value = pool_value_base.checked_add(value_base)?;
        calculate_number_of_shares_to_mint(value_base, pool_with_value, total_shares_issued)
    };
    let shares = shares_at_pre_entry_price(quote.value)?;
    let fee_shares = shares_at_pre_entry_price(quote.fee)?;
    Ok(EntryQuote {
        quote,
        shares,
        fee_shares,
        fee_recipient,
    })
}

pub(crate) fn deposit_in_denom(
    deps: DepsMut<TokenFactoryQuery>,
    env: Env,
    info: MessageInfo,
    config: &Config,
    port: PortInfo,
    coin: Coin,
    on_behalf_of: Option<String>,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    if !port.entry_enabled {
        return Err(ContractError::PortEntryDisabled { denom: port.denom });
    }
    if let Some(allowed) = &port.allowed_depositor {
        if info.sender != allowed {
            return Err(ContractError::PortDepositorNotAllowed {
                denom: port.denom.clone(),
                allowed: allowed.to_string(),
            });
        }
    }
    let recipient = match on_behalf_of {
        Some(addr) => deps.api.addr_validate(&addr)?,
        None => info.sender.clone(),
    };

    let deps_ref = deps.as_ref();
    let deposit_cap = get_deposit_cap(&deps_ref, &config.control_center_contract)?;
    let pool_info = get_control_center_pool_info(&deps_ref, &config.control_center_contract)?;

    // As for the deposit denom: the pool value already includes the tokens just received.
    if pool_info.total_pool_value > deposit_cap {
        return Err(new_generic_error("deposit cap has been reached"));
    }

    let holdings = holdings(&deps_ref, &env, &port)?;
    let held_before = holdings.total()?.checked_sub(coin.amount)?;
    let gross_value_base = value_in_base_tokens(&deps_ref, config, &port.denom, coin.amount)?;
    let pool_before = pool_info.total_pool_value.checked_sub(gross_value_base)?;

    let entry = price_entry(
        &deps_ref,
        config,
        &port,
        coin.amount,
        held_before,
        pool_before,
        pool_info.total_shares_issued,
    )?;

    // The cap applies to what the port adapter itself holds after the deposit.
    let port_after = holdings.in_port.checked_add(coin.amount)?;
    if port_after > port.max {
        return Err(ContractError::PortMaxExceeded {
            denom: port.denom.clone(),
            after: port_after,
            max: port.max,
        });
    }

    let adapter = port_adapter(deps.storage, &port)?;
    ensure_adapter_accepts(&deps_ref, &env, &adapter, &port.denom, coin.amount)?;

    let forward = WasmMsg::Execute {
        contract_addr: adapter.address.to_string(),
        msg: interface::inflow_adapter::serialize_adapter_interface_msg(
            &interface::inflow_adapter::AdapterInterfaceMsg::Deposit {},
        )?,
        funds: vec![coin.clone()],
    };
    let mint = TokenFactoryMsg::MintTokens {
        denom: config.vault_shares_denom.clone(),
        amount: entry.shares,
        mint_to_address: recipient.to_string(),
    };
    let mut response = Response::new()
        .add_message(forward)
        .add_message(CosmosMsg::Custom(mint));
    if !entry.fee_shares.is_zero() {
        response = response.add_message(CosmosMsg::Custom(TokenFactoryMsg::MintTokens {
            denom: config.vault_shares_denom.clone(),
            amount: entry.fee_shares,
            mint_to_address: entry.fee_recipient.to_string(),
        }));
    }

    Ok(response
        .add_attribute("action", "deposit_in_denom")
        .add_attribute("sender", info.sender)
        .add_attribute("recipient", recipient)
        .add_attribute("denom", coin.denom)
        .add_attribute("deposit_amount", coin.amount)
        .add_attribute("value", entry.quote.value)
        .add_attribute("fee", entry.quote.fee)
        .add_attribute("vault_shares_minted", entry.shares)
        .add_attribute("fee_recipient", entry.fee_recipient)
        .add_attribute("fee_shares_minted", entry.fee_shares))
}

pub(crate) fn dry_run_deposit_in_denom(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    config: &Config,
    denom: String,
    amount: Uint128,
) -> StdResult<DryRunDepositInDenomResponse> {
    let port = load_port(deps.storage, &denom)?;
    let pool_info = get_control_center_pool_info(deps, &config.control_center_contract)?;
    let held = holdings(deps, env, &port)?.total()?;
    let entry = price_entry(
        deps,
        config,
        &port,
        amount,
        held,
        pool_info.total_pool_value,
        pool_info.total_shares_issued,
    )
    .map_err(|e| StdError::generic_err(e.to_string()))?;
    Ok(DryRunDepositInDenomResponse {
        value: entry.quote.value,
        fee: entry.quote.fee,
        shares: entry.shares,
    })
}

// ========== WITHDRAW ==========

/// The port's exit quote for shares worth `value` (deposit denom).
fn quote_exit(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    config: &Config,
    port: &PortInfo,
    value: Uint128,
) -> StdResult<QuoteExitResponse> {
    let adapter = port_adapter(deps.storage, port)?;
    let pool_info = get_control_center_pool_info(deps, &config.control_center_contract)?;
    let pool_value =
        convert_base_token_into_deposit_token(deps, config, pool_info.total_pool_value)?;
    let held = holdings(deps, env, port)?.total()?;
    query_port(
        deps,
        &adapter.address,
        PortInterfaceQueryMsg::QuoteExit {
            value,
            held,
            pool_value,
        },
    )
}

/// Deposit denom the vault can spare for a port exit: the instant-exit rule (balance minus
/// what funded queue entries are owed).
fn base_available(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    config: &Config,
) -> StdResult<Uint128> {
    get_balance_available_for_pending_withdrawals(
        deps,
        env.contract.address.as_ref(),
        &config.deposit_denom,
        &load_withdrawal_queue_info(deps.storage)?,
    )
}

pub(crate) fn withdraw_in_denom(
    deps: DepsMut<TokenFactoryQuery>,
    env: Env,
    info: MessageInfo,
    config: &Config,
    denom: String,
    on_behalf_of: Option<String>,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    verify_not_paused(deps.storage)?;
    let port = load_port_or_err(deps.storage, &denom)?;
    if !port.exit_enabled {
        return Err(ContractError::PortExitDisabled { denom });
    }

    let shares = cw_utils::must_pay(&info, &config.vault_shares_denom)?;
    let withdrawer = match on_behalf_of {
        Some(address) => deps.api.addr_validate(&address)?,
        None => info.sender.clone(),
    };

    let deps_ref = deps.as_ref();
    // Exits need the live rate (the pool value may be using the last good one).
    port_rate(&deps_ref, config, &port)?;
    let value = query_shares_equivalent_value(&deps_ref, config, shares)?;
    if value.is_zero() {
        return Err(new_generic_error("cannot withdraw zero amount"));
    }

    let quote = quote_exit(&deps_ref, &env, config, &port, value)?;
    if quote.amount.is_zero() {
        return Err(new_generic_error("cannot withdraw zero amount"));
    }
    let available = base_available(&deps_ref, &env, config)?;
    if quote.base_needed > available {
        return Err(ContractError::InsufficientBalance {
            available,
            required: quote.base_needed,
        });
    }

    let adapter = port_adapter(deps.storage, &port)?;
    let funds = if quote.base_needed.is_zero() {
        vec![]
    } else {
        vec![Coin::new(quote.base_needed, config.deposit_denom.clone())]
    };
    let release = WasmMsg::Execute {
        contract_addr: adapter.address.to_string(),
        msg: serialize_port_interface_msg(&PortInterfaceMsg::Release {
            amount: quote.amount,
            recipient: withdrawer.to_string(),
        })?,
        funds,
    };
    let burn = TokenFactoryMsg::BurnTokens {
        denom: config.vault_shares_denom.clone(),
        amount: shares,
        burn_from_address: None,
    };

    Ok(Response::new()
        .add_message(release)
        .add_message(CosmosMsg::Custom(burn))
        .add_attribute("action", "withdraw_in_denom")
        .add_attribute("sender", info.sender)
        .add_attribute("withdrawer", withdrawer)
        .add_attribute("vault_shares_sent", shares)
        .add_attribute("denom", denom)
        .add_attribute("value", value)
        .add_attribute("paid_out_amount", quote.amount)
        .add_attribute("fee", quote.fee)
        .add_attribute("base_sent_to_port", quote.base_needed))
}

pub(crate) fn dry_run_withdraw_in_denom(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    config: &Config,
    denom: String,
    shares: Uint128,
) -> StdResult<DryRunWithdrawInDenomResponse> {
    let port = load_port(deps.storage, &denom)?;
    let value = query_shares_equivalent_value(deps, config, shares)?;
    let quote = quote_exit(deps, env, config, &port, value)?;
    Ok(DryRunWithdrawInDenomResponse {
        value,
        amount: quote.amount,
        fee: quote.fee,
        base_needed: quote.base_needed,
        base_available: base_available(deps, env, config)?,
    })
}

pub(crate) fn max_withdraw_in_denom(
    deps: &Deps<TokenFactoryQuery>,
    env: &Env,
    config: &Config,
    denom: String,
) -> StdResult<MaxWithdrawInDenomResponse> {
    let port = load_port(deps.storage, &denom)?;
    let adapter = port_adapter(deps.storage, &port)?;
    let pool_info = get_control_center_pool_info(deps, &config.control_center_contract)?;
    let pool_value =
        convert_base_token_into_deposit_token(deps, config, pool_info.total_pool_value)?;
    let held = holdings(deps, env, &port)?.total()?;
    let max: MaxExitResponse = query_port(
        deps,
        &adapter.address,
        PortInterfaceQueryMsg::MaxExit {
            base_available: base_available(deps, env, config)?,
            held,
            pool_value,
        },
    )?;

    // Shares worth at most `max.value`.
    let value_base = convert_deposit_token_into_base_token(deps, config, max.value)?;
    let shares = if pool_info.total_pool_value.is_zero() {
        Uint128::zero()
    } else {
        value_base.multiply_ratio(pool_info.total_shares_issued, pool_info.total_pool_value)
    };
    Ok(MaxWithdrawInDenomResponse {
        value: max.value,
        amount: max.amount,
        shares,
    })
}

// ========== DEPLOYMENT ==========

pub(crate) fn withdraw_for_deployment_in_denom(
    deps: DepsMut<TokenFactoryQuery>,
    env: Env,
    info: MessageInfo,
    config: &Config,
    denom: String,
    amount: Uint128,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    validate_address_is_whitelisted(&deps, info.sender.clone())?;
    let port = load_port_or_err(deps.storage, &denom)?;

    // The withdrawal queue reserves only the deposit denom: all of the vault's own balance of
    // a port denom is available.
    let available = deps
        .querier
        .query_balance(env.contract.address.as_str(), &port.denom)?
        .amount;
    if available.is_zero() {
        return Err(new_generic_error("no funds are available for deployment"));
    }
    let amount_to_withdraw = available.min(amount);
    let value_base = value_in_base_tokens(&deps.as_ref(), config, &denom, amount_to_withdraw)?;

    Ok(Response::new()
        .add_message(CosmosMsg::Bank(cosmwasm_std::BankMsg::Send {
            to_address: info.sender.to_string(),
            amount: vec![Coin::new(amount_to_withdraw, denom.clone())],
        }))
        .add_message(build_update_deployed_amount_msg(
            value_base,
            DeploymentDirection::Add,
            config,
        )?)
        .add_attribute("action", "withdraw_for_deployment")
        .add_attribute("sender", info.sender)
        .add_attribute("denom", denom)
        .add_attribute("amount_requested", amount)
        .add_attribute("amount_withdrawn", amount_to_withdraw)
        .add_attribute("value", value_base))
}
