//! hATOM port adapter: holds the Inflow ATOM vault's hATOM, prices entries and exits in hATOM
//! for the vault, and mints hATOM from ATOM the vault sends along when it doesn't hold enough.
//!
//! Like the other Hub adapters, it keeps its own admins and depositor registry, managed through
//! `standard_action`. The hATOM rules: one denom (hATOM), one depositor (the vault), the port calls
//! of `interface::inflow_port`.

use cosmwasm_std::entry_point;
use cosmwasm_std::{
    to_json_binary, Addr, BankMsg, Binary, Coin, CosmosMsg, Decimal, Deps, DepsMut, Env,
    MessageInfo, Order, Response, StdError, StdResult, Uint128, WasmMsg,
};
use cw2::set_contract_version;
use cw_utils::one_coin;

use interface::h_token::{
    HTokenConfigResponse, HTokenExecuteMsg, HTokenMintSimulation, HTokenQueryMsg,
    HTokenRateResponse, HTokenStateResponse,
};

use crate::error::ContractError;
use crate::fee::{FeeCurve, ReferenceLimits};
use crate::msg::{
    AdapterInterfaceMsg, AdapterInterfaceQueryMsg, AdminsResponse, AllPositionsResponse,
    AvailableAmountResponse, ConfigResponse, DepositorPositionResponse, DepositorPositionsResponse,
    ExecuteMsg, HatomPortAdapterMsg, InstantiateMsg, MaxExitResponse, MigrateMsg, PortInterfaceMsg,
    PortInterfaceQueryMsg, PortRateResponse, QueryMsg, QuoteEntryResponse, QuoteExitResponse,
    RegisteredDepositorInfo, RegisteredDepositorsResponse, TimeEstimateResponse,
};
use crate::state::{Config, Depositor, ADMINS, CONFIG, WHITELISTED_DEPOSITORS};
use crate::validation::{validate_admin_caller, validate_depositor_caller};

pub const CONTRACT_NAME: &str = env!("CARGO_PKG_NAME");
pub const CONTRACT_VERSION: &str = env!("CARGO_PKG_VERSION");

// ========== INSTANTIATE / MIGRATE ==========

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn instantiate(
    deps: DepsMut,
    _env: Env,
    _info: MessageInfo,
    msg: InstantiateMsg,
) -> Result<Response, ContractError> {
    msg.fee_curve.validate()?;
    msg.reference_limits.validate()?;

    let hatom_contract = deps.api.addr_validate(&msg.hatom_contract)?;
    let hatom_config: HTokenConfigResponse = deps
        .querier
        .query_wasm_smart(hatom_contract.to_string(), &HTokenQueryMsg::Config {})?;
    let hatom_state: HTokenStateResponse = deps
        .querier
        .query_wasm_smart(hatom_contract.to_string(), &HTokenQueryMsg::State {})?;

    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;

    if msg.admins.is_empty() {
        return Err(ContractError::AtLeastOneAdmin {});
    }
    let mut admins: Vec<Addr> = Vec::new();
    for admin in &msg.admins {
        let addr = deps.api.addr_validate(admin)?;
        if admins.contains(&addr) {
            return Err(ContractError::AdminAlreadyExists {
                admin: admin.clone(),
            });
        }
        admins.push(addr);
    }
    ADMINS.save(deps.storage, &admins)?;

    if let Some(depositor) = msg.depositor {
        let addr = deps.api.addr_validate(&depositor)?;
        WHITELISTED_DEPOSITORS.save(deps.storage, addr, &Depositor { enabled: true })?;
    }

    let config = Config {
        hatom_contract,
        hatom_denom: hatom_config.denom,
        base_denom: hatom_state.bond_denom,
        fee_curve: msg.fee_curve,
        fee_recipient: deps.api.addr_validate(&msg.fee_recipient)?,
        operator: msg
            .operator
            .map(|operator| deps.api.addr_validate(&operator))
            .transpose()?,
        reference_limits: msg.reference_limits,
        last_reference_update: None,
    };
    CONFIG.save(deps.storage, &config)?;

    Ok(Response::new()
        .add_attribute("action", "instantiate")
        .add_attribute("contract_name", CONTRACT_NAME)
        .add_attribute("contract_version", CONTRACT_VERSION)
        .add_attribute("hatom_contract", config.hatom_contract)
        .add_attribute("hatom_denom", config.hatom_denom)
        .add_attribute("base_denom", config.base_denom)
        .add_attribute("fee_recipient", config.fee_recipient)
        .add_attribute("operator", optional_attribute(config.operator.as_ref()))
        .add_attribute("max_step", config.reference_limits.max_step.to_string())
        .add_attribute(
            "min_interval_seconds",
            config.reference_limits.min_interval_seconds.to_string(),
        ))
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
        ExecuteMsg::StandardAction(standard) => {
            dispatch_execute_standard(deps, env, info, &config, standard)
        }
        ExecuteMsg::PortAction(port) => dispatch_execute_port(deps, env, info, &config, port),
        ExecuteMsg::CustomAction(custom) => {
            dispatch_execute_custom(deps, env, info, config, custom)
        }
    }
}

fn dispatch_execute_port(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: &Config,
    msg: PortInterfaceMsg,
) -> Result<Response, ContractError> {
    match msg {
        PortInterfaceMsg::Release { amount, recipient } => {
            execute_release(deps, env, info, config, amount, recipient)
        }
    }
}

fn dispatch_execute_custom(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: Config,
    msg: HatomPortAdapterMsg,
) -> Result<Response, ContractError> {
    match msg {
        HatomPortAdapterMsg::UpdateFeeCurve { fee_curve } => {
            execute_update_fee_curve(deps, info, config, fee_curve)
        }
        HatomPortAdapterMsg::UpdateFeeRecipient { fee_recipient } => {
            execute_update_fee_recipient(deps, info, config, fee_recipient)
        }
        HatomPortAdapterMsg::UpdateOperator { operator } => {
            execute_update_operator(deps, info, config, operator)
        }
        HatomPortAdapterMsg::UpdateReferenceLimits { reference_limits } => {
            execute_update_reference_limits(deps, info, config, reference_limits)
        }
        HatomPortAdapterMsg::UpdateReference { reference } => {
            execute_update_reference(deps, env, info, config, reference)
        }
    }
}

fn dispatch_execute_standard(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: &Config,
    msg: AdapterInterfaceMsg,
) -> Result<Response, ContractError> {
    match msg {
        AdapterInterfaceMsg::Deposit {} => execute_deposit(deps, info, config),
        AdapterInterfaceMsg::Withdraw { coin } => execute_withdraw(deps, env, info, config, coin),
        AdapterInterfaceMsg::RegisterDepositor {
            depositor_address,
            metadata: _,
        } => execute_register_depositor(deps, info, depositor_address),
        AdapterInterfaceMsg::UnregisterDepositor { depositor_address } => {
            execute_unregister_depositor(deps, info, depositor_address)
        }
        AdapterInterfaceMsg::SetDepositorEnabled {
            depositor_address,
            enabled,
        } => execute_set_depositor_enabled(deps, info, depositor_address, enabled),
        AdapterInterfaceMsg::AddAdmin { admin_address } => {
            execute_add_admin(deps, info, admin_address)
        }
        AdapterInterfaceMsg::RemoveAdmin { admin_address } => {
            execute_remove_admin(deps, info, admin_address)
        }
    }
}

/// hATOM only. The hATOM stays here: the port's holdings are the depositor's position.
fn execute_deposit(
    deps: DepsMut,
    info: MessageInfo,
    config: &Config,
) -> Result<Response, ContractError> {
    for coin in &info.funds {
        ensure_hatom(config, &coin.denom)?;
    }
    validate_depositor_caller(&deps, &info)?;

    let coin = one_coin(&info).map_err(|_| ContractError::InvalidFunds {
        count: info.funds.len(),
    })?;

    Ok(Response::new()
        .add_attribute("action", "deposit")
        .add_attribute("depositor", info.sender)
        .add_attribute("amount", coin.amount)
        .add_attribute("denom", &coin.denom))
}

/// hATOM only, sent to the depositor.
fn execute_withdraw(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: &Config,
    coin: Coin,
) -> Result<Response, ContractError> {
    ensure_hatom(config, &coin.denom)?;
    validate_depositor_caller(&deps, &info)?;

    if coin.amount.is_zero() {
        return Err(ContractError::ZeroAmount {});
    }

    let balance = deps
        .querier
        .query_balance(env.contract.address, coin.denom.clone())?;
    if balance.amount < coin.amount {
        return Err(ContractError::InsufficientBalance {});
    }

    Ok(Response::new()
        .add_message(BankMsg::Send {
            to_address: info.sender.to_string(),
            amount: vec![coin.clone()],
        })
        .add_attribute("action", "withdraw")
        .add_attribute("depositor", info.sender)
        .add_attribute("amount", coin.amount)
        .add_attribute("denom", coin.denom))
}

/// Admin only, and only while no depositor is registered: the port serves a single depositor.
fn execute_register_depositor(
    deps: DepsMut,
    info: MessageInfo,
    depositor_address: String,
) -> Result<Response, ContractError> {
    if let Some(existing) = registered_depositor(deps.as_ref())? {
        return Err(ContractError::SingleDepositor {
            existing: existing.to_string(),
        });
    }
    validate_admin_caller(&deps.as_ref(), &info)?;

    let addr = deps.api.addr_validate(&depositor_address)?;
    WHITELISTED_DEPOSITORS.save(deps.storage, addr, &Depositor { enabled: true })?;

    Ok(Response::new()
        .add_attribute("action", "register_depositor")
        .add_attribute("depositor_address", depositor_address))
}

fn execute_unregister_depositor(
    deps: DepsMut,
    info: MessageInfo,
    depositor_address: String,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;

    let addr = deps.api.addr_validate(&depositor_address)?;
    if !WHITELISTED_DEPOSITORS.has(deps.storage, addr.clone()) {
        return Err(ContractError::DepositorNotRegistered { depositor_address });
    }
    WHITELISTED_DEPOSITORS.remove(deps.storage, addr);

    Ok(Response::new()
        .add_attribute("action", "unregister_depositor")
        .add_attribute("depositor_address", depositor_address))
}

fn execute_set_depositor_enabled(
    deps: DepsMut,
    info: MessageInfo,
    depositor_address: String,
    enabled: bool,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;

    let addr = deps.api.addr_validate(&depositor_address)?;
    let mut depositor = WHITELISTED_DEPOSITORS
        .may_load(deps.storage, addr.clone())?
        .ok_or(ContractError::DepositorNotRegistered {
            depositor_address: depositor_address.clone(),
        })?;

    depositor.enabled = enabled;
    WHITELISTED_DEPOSITORS.save(deps.storage, addr, &depositor)?;

    Ok(Response::new()
        .add_attribute("action", "set_depositor_enabled")
        .add_attribute("depositor_address", depositor_address)
        .add_attribute("enabled", enabled.to_string()))
}

fn execute_add_admin(
    deps: DepsMut,
    info: MessageInfo,
    admin_address: String,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;

    let addr = deps.api.addr_validate(&admin_address)?;
    let mut admins = ADMINS.load(deps.storage)?;
    if admins.contains(&addr) {
        return Err(ContractError::AdminAlreadyExists {
            admin: admin_address,
        });
    }
    admins.push(addr.clone());
    ADMINS.save(deps.storage, &admins)?;

    Ok(Response::new()
        .add_attribute("action", "add_admin")
        .add_attribute("admin", addr)
        .add_attribute("added_by", info.sender))
}

fn execute_remove_admin(
    deps: DepsMut,
    info: MessageInfo,
    admin_address: String,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;

    let addr = deps.api.addr_validate(&admin_address)?;
    let mut admins = ADMINS.load(deps.storage)?;
    if !admins.contains(&addr) {
        return Err(ContractError::AdminNotFound {
            admin: admin_address,
        });
    }
    admins.retain(|a| a != addr);
    if admins.is_empty() {
        return Err(ContractError::CannotRemoveLastAdmin {});
    }
    ADMINS.save(deps.storage, &admins)?;

    Ok(Response::new()
        .add_attribute("action", "remove_admin")
        .add_attribute("admin", addr)
        .add_attribute("removed_by", info.sender))
}

fn ensure_hatom(config: &Config, denom: &str) -> Result<(), ContractError> {
    if denom != config.hatom_denom {
        return Err(ContractError::WrongDenom {
            expected: config.hatom_denom.clone(),
            denom: denom.to_string(),
        });
    }
    Ok(())
}

/// Pays `amount` hATOM to `recipient`: from the hATOM held, and for the rest by minting with the
/// bond denom attached (`MintFromNative`, minted to this contract, at least the shortfall).
/// The mint runs before the send, so the send covers what was just minted. Any surplus from the
/// mint stays here and counts in the vault's position.
fn execute_release(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    config: &Config,
    amount: Uint128,
    recipient: String,
) -> Result<Response, ContractError> {
    validate_depositor_caller(&deps, &info)?;
    let recipient = deps.api.addr_validate(&recipient)?;
    if amount.is_zero() {
        return Err(StdError::generic_err("release amount must be positive").into());
    }

    let mut base_sent = Uint128::zero();
    for coin in &info.funds {
        if coin.denom != config.base_denom {
            return Err(ContractError::UnexpectedFunds(coin.to_string()));
        }
        base_sent = base_sent.checked_add(coin.amount)?;
    }

    // The funds attached are already in this contract's balance, but they are the bond denom,
    // so the hATOM balance is what was held before the call.
    let held = hatom_balance(deps.as_ref(), &env.contract.address, config)?;

    let mut response = Response::new()
        .add_attribute("action", "release")
        .add_attribute("recipient", recipient.to_string())
        .add_attribute("amount", amount)
        .add_attribute("held", held)
        .add_attribute("base_sent", base_sent);

    if amount <= held {
        if !base_sent.is_zero() {
            return Err(ContractError::UnexpectedFunds(format!(
                "{base_sent}{} sent, but {held} hATOM held covers {amount}",
                config.base_denom
            )));
        }
    } else {
        let shortfall = amount - held;
        if base_sent.is_zero() {
            return Err(ContractError::CannotRelease {
                amount: amount.to_string(),
                held: held.to_string(),
                base_sent: base_sent.to_string(),
            });
        }
        response = response
            .add_message(WasmMsg::Execute {
                contract_addr: config.hatom_contract.to_string(),
                msg: to_json_binary(&HTokenExecuteMsg::MintFromNative {
                    validator: None,
                    recipient: None,
                    max_legs: None,
                    min_out: Some(shortfall),
                })?,
                funds: vec![Coin::new(base_sent, config.base_denom.clone())],
            })
            .add_attribute("minted_at_least", shortfall);
    }

    Ok(response.add_message(CosmosMsg::Bank(BankMsg::Send {
        to_address: recipient.to_string(),
        amount: vec![Coin::new(amount, config.hatom_denom.clone())],
    })))
}

fn execute_update_fee_curve(
    deps: DepsMut,
    info: MessageInfo,
    mut config: Config,
    fee_curve: FeeCurve,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;
    fee_curve.validate()?;
    config.fee_curve = fee_curve.clone();
    CONFIG.save(deps.storage, &config)?;

    Ok(Response::new()
        .add_attribute("action", "update_fee_curve")
        .add_attribute("sender", info.sender)
        .add_attribute("reference", fee_curve.reference)
        .add_attribute("target", fee_curve.target.to_string())
        .add_attribute("band", fee_curve.band.to_string())
        .add_attribute("slope", fee_curve.slope.to_string())
        .add_attribute("max_fee", fee_curve.max_fee.to_string()))
}

fn execute_update_fee_recipient(
    deps: DepsMut,
    info: MessageInfo,
    mut config: Config,
    fee_recipient: String,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;
    config.fee_recipient = deps.api.addr_validate(&fee_recipient)?;
    CONFIG.save(deps.storage, &config)?;

    Ok(Response::new()
        .add_attribute("action", "update_fee_recipient")
        .add_attribute("sender", info.sender)
        .add_attribute("fee_recipient", config.fee_recipient))
}

/// Admin only. The time of the last operator update of `reference` is kept: the interval applies
/// to the role, whoever holds it.
fn execute_update_operator(
    deps: DepsMut,
    info: MessageInfo,
    mut config: Config,
    operator: Option<String>,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;
    config.operator = operator
        .map(|operator| deps.api.addr_validate(&operator))
        .transpose()?;
    CONFIG.save(deps.storage, &config)?;

    Ok(Response::new()
        .add_attribute("action", "update_operator")
        .add_attribute("sender", info.sender)
        .add_attribute("operator", optional_attribute(config.operator.as_ref())))
}

fn execute_update_reference_limits(
    deps: DepsMut,
    info: MessageInfo,
    mut config: Config,
    reference_limits: ReferenceLimits,
) -> Result<Response, ContractError> {
    validate_admin_caller(&deps.as_ref(), &info)?;
    reference_limits.validate()?;
    config.reference_limits = reference_limits;
    CONFIG.save(deps.storage, &config)?;

    Ok(Response::new()
        .add_attribute("action", "update_reference_limits")
        .add_attribute("sender", info.sender)
        .add_attribute("max_step", config.reference_limits.max_step.to_string())
        .add_attribute(
            "min_interval_seconds",
            config.reference_limits.min_interval_seconds.to_string(),
        ))
}

/// Operator only: sets the curve's `reference`, within `max_step` of the current one (whoever set
/// it) and at least `min_interval_seconds` after the operator's previous update (the first has no
/// wait). The rest of the curve is unchanged.
fn execute_update_reference(
    deps: DepsMut,
    env: Env,
    info: MessageInfo,
    mut config: Config,
    reference: Uint128,
) -> Result<Response, ContractError> {
    if config.operator.as_ref() != Some(&info.sender) {
        return Err(ContractError::UnauthorizedOperator {});
    }

    let mut fee_curve = config.fee_curve.clone();
    fee_curve.reference = reference;
    fee_curve.validate()?;

    let now = env.block.time;
    if let Some(last) = config.last_reference_update {
        let next_allowed = last.plus_seconds(config.reference_limits.min_interval_seconds);
        if now < next_allowed {
            return Err(ContractError::ReferenceUpdateTooSoon {
                next_allowed: next_allowed.seconds(),
            });
        }
    }

    let previous = config.fee_curve.reference;
    let (min, max) = config.reference_limits.bounds(previous);
    if reference < min || reference > max {
        return Err(ContractError::ReferenceStepTooLarge {
            reference: reference.to_string(),
            min: min.to_string(),
            max: max.to_string(),
        });
    }

    config.fee_curve = fee_curve;
    config.last_reference_update = Some(now);
    CONFIG.save(deps.storage, &config)?;

    Ok(Response::new()
        .add_attribute("action", "update_reference")
        .add_attribute("sender", info.sender)
        .add_attribute("previous_reference", previous)
        .add_attribute("reference", reference)
        .add_attribute("updated_at", now.seconds().to_string()))
}

fn optional_attribute(addr: Option<&Addr>) -> String {
    addr.map(Addr::to_string)
        .unwrap_or_else(|| "none".to_string())
}

// ========== QUERY ==========

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn query(deps: Deps, env: Env, msg: QueryMsg) -> StdResult<Binary> {
    let config = CONFIG.load(deps.storage)?;
    match msg {
        QueryMsg::StandardQuery(standard) => query_standard(deps, env, &config, standard),
        QueryMsg::PortQuery(port) => query_port(deps, env, &config, port),
    }
}

fn query_standard(
    deps: Deps,
    env: Env,
    config: &Config,
    msg: AdapterInterfaceQueryMsg,
) -> StdResult<Binary> {
    let held = || hatom_balance(deps, &env.contract.address, config);
    match msg {
        AdapterInterfaceQueryMsg::Config {} => to_json_binary(&ConfigResponse {
            config: config.clone(),
        }),
        AdapterInterfaceQueryMsg::AvailableForDeposit { denom, .. } => {
            to_json_binary(&AvailableAmountResponse {
                amount: if denom == config.hatom_denom {
                    Uint128::MAX
                } else {
                    Uint128::zero()
                },
            })
        }
        AdapterInterfaceQueryMsg::AvailableForWithdraw { denom, .. } => {
            to_json_binary(&AvailableAmountResponse {
                amount: if denom == config.hatom_denom {
                    held()?
                } else {
                    Uint128::zero()
                },
            })
        }
        AdapterInterfaceQueryMsg::TimeToWithdraw { .. } => to_json_binary(&TimeEstimateResponse {
            blocks: 0,
            seconds: 0,
        }),
        AdapterInterfaceQueryMsg::AllPositions {} => to_json_binary(&AllPositionsResponse {
            positions: non_zero_coin(held()?, &config.hatom_denom),
        }),
        AdapterInterfaceQueryMsg::DepositorPosition {
            depositor_address,
            denom,
        } => {
            let amount = if denom == config.hatom_denom && is_registered(deps, &depositor_address)?
            {
                held()?
            } else {
                Uint128::zero()
            };
            to_json_binary(&DepositorPositionResponse { amount })
        }
        AdapterInterfaceQueryMsg::DepositorPositions { depositor_address } => {
            let positions = if is_registered(deps, &depositor_address)? {
                non_zero_coin(held()?, &config.hatom_denom)
            } else {
                vec![]
            };
            to_json_binary(&DepositorPositionsResponse { positions })
        }
        AdapterInterfaceQueryMsg::RegisteredDepositors { enabled } => {
            to_json_binary(&query_registered_depositors(deps, enabled)?)
        }
        AdapterInterfaceQueryMsg::Admins {} => to_json_binary(&query_admins(deps)?),
    }
}

fn query_registered_depositors(
    deps: Deps,
    enabled: Option<bool>,
) -> StdResult<RegisteredDepositorsResponse> {
    let depositors = WHITELISTED_DEPOSITORS
        .range(deps.storage, None, None, Order::Ascending)
        .filter_map(|item| {
            item.ok().and_then(|(addr, depositor)| {
                if enabled.is_some_and(|enabled| depositor.enabled != enabled) {
                    return None;
                }
                Some(RegisteredDepositorInfo {
                    depositor_address: addr.to_string(),
                    enabled: depositor.enabled,
                })
            })
        })
        .collect();

    Ok(RegisteredDepositorsResponse { depositors })
}

fn query_admins(deps: Deps) -> StdResult<AdminsResponse> {
    let admins = ADMINS.load(deps.storage)?;
    Ok(AdminsResponse {
        admins: admins.into_iter().map(|a| a.to_string()).collect(),
    })
}

fn query_port(
    deps: Deps,
    env: Env,
    config: &Config,
    msg: PortInterfaceQueryMsg,
) -> StdResult<Binary> {
    let rate = hatom_rate(deps, config)?;
    match msg {
        PortInterfaceQueryMsg::Rate {} => to_json_binary(&PortRateResponse {
            base_denom: config.base_denom.clone(),
            rate,
        }),
        // The fee is measured against the curve's `reference`, not the vault's pool value:
        // `pool_value` is not used (an entrant could move it within its transaction).
        PortInterfaceQueryMsg::QuoteEntry {
            amount,
            held,
            pool_value: _,
        } => to_json_binary(&quote_entry(config, rate, amount, held)?),
        PortInterfaceQueryMsg::QuoteExit { value, .. } => {
            let port_held = hatom_balance(deps, &env.contract.address, config)?;
            to_json_binary(&quote_exit(deps, config, rate, port_held, value)?)
        }
        PortInterfaceQueryMsg::MaxExit { base_available, .. } => {
            let port_held = hatom_balance(deps, &env.contract.address, config)?;
            to_json_binary(&max_exit(deps, config, rate, port_held, base_available)?)
        }
    }
}

/// Entry worth `amount × rate`, less the curve's fee for moving the vault's hATOM value from
/// `held × rate` to `(held + amount) × rate`, measured against the curve's `reference`. Values
/// rounded down, the fee up (in favor of the vault's holders). The fee goes to the configured
/// fee recipient, as vault shares the vault mints for it.
pub fn quote_entry(
    config: &Config,
    rate: Decimal,
    amount: Uint128,
    held: Uint128,
) -> StdResult<QuoteEntryResponse> {
    let gross = amount.mul_floor(rate);
    let held_value = held.mul_floor(rate);
    let fee = config.fee_curve.entry_fee(gross, held_value)?.min(gross);
    Ok(QuoteEntryResponse {
        value: gross - fee,
        fee,
        fee_recipient: config.fee_recipient.to_string(),
    })
}

/// Exit worth `value`: paid from the hATOM held when it covers it; otherwise all the hATOM held
/// plus what the bond denom for the rest mints (`SimulateMintNative`), so the mint's imbalance
/// fee (or rebate) goes to the exiter. No exit fee in M1.
pub fn quote_exit(
    deps: Deps,
    config: &Config,
    rate: Decimal,
    port_held: Uint128,
    value: Uint128,
) -> StdResult<QuoteExitResponse> {
    let gross_units = value
        .checked_div_floor(rate)
        .map_err(|e| StdError::generic_err(e.to_string()))?;
    if gross_units <= port_held {
        return Ok(QuoteExitResponse {
            amount: gross_units,
            fee: Uint128::zero(),
            base_needed: Uint128::zero(),
        });
    }

    // The hATOM held is counted at its value rounded up, so the bond denom asked for the rest
    // never exceeds the exit's value.
    let held_value = port_held.mul_ceil(rate);
    let base_needed = value.saturating_sub(held_value);
    let minted = if base_needed.is_zero() {
        Uint128::zero()
    } else {
        simulate_mint(deps, config, base_needed)?
    };
    Ok(QuoteExitResponse {
        amount: port_held.checked_add(minted)?,
        fee: Uint128::zero(),
        base_needed,
    })
}

/// The largest exit payable now: the hATOM held, plus whatever `base_available` mints. If hATOM
/// can't mint (paused, no target), only the hATOM held.
pub fn max_exit(
    deps: Deps,
    config: &Config,
    rate: Decimal,
    port_held: Uint128,
    base_available: Uint128,
) -> StdResult<MaxExitResponse> {
    let held_value = port_held.mul_floor(rate);
    let can_mint = !base_available.is_zero() && simulate_mint(deps, config, base_available).is_ok();
    let value = if can_mint {
        port_held.mul_ceil(rate).checked_add(base_available)?
    } else {
        held_value
    };
    let quote = quote_exit(deps, config, rate, port_held, value)?;
    Ok(MaxExitResponse {
        value,
        amount: quote.amount,
        base_needed: quote.base_needed,
    })
}

fn simulate_mint(deps: Deps, config: &Config, amount: Uint128) -> StdResult<Uint128> {
    let simulation: HTokenMintSimulation = deps.querier.query_wasm_smart(
        config.hatom_contract.to_string(),
        &HTokenQueryMsg::SimulateMintNative {
            amount,
            validator: None,
            max_legs: None,
        },
    )?;
    Ok(simulation.minted)
}

fn hatom_rate(deps: Deps, config: &Config) -> StdResult<Decimal> {
    let response: HTokenRateResponse = deps
        .querier
        .query_wasm_smart(config.hatom_contract.to_string(), &HTokenQueryMsg::Rate {})?;
    let rate = response.rate()?;
    if rate.is_zero() {
        return Err(StdError::generic_err("hATOM rate is zero"));
    }
    Ok(rate)
}

fn hatom_balance(deps: Deps, address: &Addr, config: &Config) -> StdResult<Uint128> {
    Ok(deps
        .querier
        .query_balance(address, &config.hatom_denom)?
        .amount)
}

fn non_zero_coin(amount: Uint128, denom: &str) -> Vec<Coin> {
    if amount.is_zero() {
        vec![]
    } else {
        vec![Coin::new(amount, denom)]
    }
}

fn is_registered(deps: Deps, address: &str) -> StdResult<bool> {
    let Ok(addr) = deps.api.addr_validate(address) else {
        return Ok(false);
    };
    Ok(WHITELISTED_DEPOSITORS.has(deps.storage, addr))
}

fn registered_depositor(deps: Deps) -> StdResult<Option<Addr>> {
    WHITELISTED_DEPOSITORS
        .keys(deps.storage, None, None, Order::Ascending)
        .next()
        .transpose()
}
