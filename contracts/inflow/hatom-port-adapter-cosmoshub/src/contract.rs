//! hATOM port adapter: holds the Inflow ATOM vault's hATOM, prices entries and exits in hATOM
//! for the vault, and mints hATOM from ATOM the vault sends along when it doesn't hold enough.
//!
//! Admin and depositor management is the basic adapter's (`basic-adapter-cosmoshub`, used as a
//! library with the same storage). This contract adds the hATOM rules on top: one denom (hATOM),
//! one depositor (the vault), the port calls of `interface::inflow_port`.

#[allow(unused_imports)]
use cosmwasm_std::entry_point;
use cosmwasm_std::{
    to_json_binary, Addr, BankMsg, Binary, Coin, CosmosMsg, Decimal, Deps, DepsMut, Env,
    MessageInfo, Order, Response, StdError, StdResult, Uint128, WasmMsg,
};
use cw2::set_contract_version;

use basic_adapter_cosmoshub::{
    contract as basic, msg as basic_msg,
    state::WHITELISTED_DEPOSITORS,
    validation::{validate_admin_caller, validate_depositor_caller},
};
use interface::h_token::{
    HTokenConfigResponse, HTokenExecuteMsg, HTokenMintSimulation, HTokenQueryMsg,
    HTokenRateResponse, HTokenStateResponse,
};

use crate::error::ContractError;
use crate::fee::FeeCurve;
use crate::msg::{
    AdapterInterfaceMsg, AdapterInterfaceQueryMsg, AllPositionsResponse, AvailableAmountResponse,
    ConfigResponse, DepositorPositionResponse, DepositorPositionsResponse, ExecuteMsg,
    InstantiateMsg, MaxExitResponse, MigrateMsg, PortInterfaceMsg, PortInterfaceQueryMsg,
    PortRateResponse, QueryMsg, QuoteEntryResponse, QuoteExitResponse, TimeEstimateResponse,
};
use crate::state::{Config, CONFIG};

pub const CONTRACT_NAME: &str = env!("CARGO_PKG_NAME");
pub const CONTRACT_VERSION: &str = env!("CARGO_PKG_VERSION");

// ========== INSTANTIATE / MIGRATE ==========

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn instantiate(
    mut deps: DepsMut,
    env: Env,
    info: MessageInfo,
    msg: InstantiateMsg,
) -> Result<Response, ContractError> {
    msg.fee_curve.validate()?;

    let hatom_contract = deps.api.addr_validate(&msg.hatom_contract)?;
    let hatom_config: HTokenConfigResponse = deps
        .querier
        .query_wasm_smart(hatom_contract.to_string(), &HTokenQueryMsg::Config {})?;
    let hatom_state: HTokenStateResponse = deps
        .querier
        .query_wasm_smart(hatom_contract.to_string(), &HTokenQueryMsg::State {})?;

    // Admins and the depositor are the basic adapter's.
    basic::instantiate(
        deps.branch(),
        env,
        info,
        basic_msg::InstantiateMsg {
            admins: msg.admins,
            initial_depositors: msg.depositor.into_iter().collect(),
        },
    )?;
    set_contract_version(deps.storage, CONTRACT_NAME, CONTRACT_VERSION)?;

    let config = Config {
        hatom_contract,
        hatom_denom: hatom_config.denom,
        base_denom: hatom_state.bond_denom,
        fee_curve: msg.fee_curve,
    };
    CONFIG.save(deps.storage, &config)?;

    Ok(Response::new()
        .add_attribute("action", "instantiate")
        .add_attribute("contract_name", CONTRACT_NAME)
        .add_attribute("contract_version", CONTRACT_VERSION)
        .add_attribute("hatom_contract", config.hatom_contract)
        .add_attribute("hatom_denom", config.hatom_denom)
        .add_attribute("base_denom", config.base_denom))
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
            match &standard {
                AdapterInterfaceMsg::Deposit {} => {
                    for coin in &info.funds {
                        ensure_hatom(&config, &coin.denom)?;
                    }
                }
                AdapterInterfaceMsg::Withdraw { coin } => ensure_hatom(&config, &coin.denom)?,
                AdapterInterfaceMsg::RegisterDepositor { .. } => {
                    if let Some(existing) = registered_depositor(deps.as_ref())? {
                        return Err(ContractError::SingleDepositor {
                            existing: existing.to_string(),
                        });
                    }
                }
                _ => {}
            }
            Ok(basic::execute(
                deps,
                env,
                info,
                basic_msg::ExecuteMsg::StandardAction(standard),
            )?)
        }
        ExecuteMsg::PortAction(PortInterfaceMsg::Release { amount, recipient }) => {
            execute_release(deps, env, info, &config, amount, recipient)
        }
        ExecuteMsg::UpdateFeeCurve { fee_curve } => {
            execute_update_fee_curve(deps, info, config, fee_curve)
        }
    }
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
        .add_attribute("target", fee_curve.target.to_string())
        .add_attribute("band", fee_curve.band.to_string())
        .add_attribute("slope", fee_curve.slope.to_string())
        .add_attribute("max_fee", fee_curve.max_fee.to_string()))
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
        AdapterInterfaceQueryMsg::RegisteredDepositors { .. }
        | AdapterInterfaceQueryMsg::Admins {} => {
            basic::query(deps, env, basic_msg::QueryMsg::StandardQuery(msg))
        }
    }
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
        PortInterfaceQueryMsg::QuoteEntry {
            amount,
            held,
            pool_value,
        } => to_json_binary(&quote_entry(config, rate, amount, held, pool_value)?),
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

/// Entry worth `amount × rate`, less the curve's fee for moving the vault's hATOM share from
/// `held / pool_value` to `(held + amount) / (pool_value + value)`. Values rounded down, the fee
/// up (in favor of the vault's holders).
pub fn quote_entry(
    config: &Config,
    rate: Decimal,
    amount: Uint128,
    held: Uint128,
    pool_value: Uint128,
) -> StdResult<QuoteEntryResponse> {
    let gross = amount.mul_floor(rate);
    let held_value = held.mul_floor(rate);
    let fee = config
        .fee_curve
        .entry_fee(gross, held_value, pool_value)?
        .min(gross);
    Ok(QuoteEntryResponse {
        value: gross - fee,
        fee,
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
