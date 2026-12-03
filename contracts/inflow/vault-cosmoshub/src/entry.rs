//! Wasm entry points of the Cosmos Hub vault for `execute` and `query`. They accept the shared
//! Inflow vault messages (handled by `contract::execute` / `contract::query`, as before) and the
//! Hub-only ones (`ports::execute_hub` / `ports::query_hub`).

#[allow(unused_imports)]
use cosmwasm_std::entry_point;
use cosmwasm_std::{Binary, Deps, DepsMut, Env, MessageInfo, Response, StdResult};
use token_bindings::{TokenFactoryMsg, TokenFactoryQuery};

use crate::{
    contract,
    error::ContractError,
    msg::{ExecuteMsg, QueryMsg},
    ports,
};

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn execute(
    deps: DepsMut<TokenFactoryQuery>,
    env: Env,
    info: MessageInfo,
    msg: ExecuteMsg,
) -> Result<Response<TokenFactoryMsg>, ContractError> {
    match msg {
        ExecuteMsg::Base(msg) => contract::execute(deps, env, info, msg),
        ExecuteMsg::Hub(msg) => ports::execute_hub(deps, env, info, msg),
    }
}

#[cfg_attr(not(feature = "library"), entry_point)]
pub fn query(deps: Deps<TokenFactoryQuery>, env: Env, msg: QueryMsg) -> StdResult<Binary> {
    match msg {
        QueryMsg::Base(msg) => contract::query(deps, env, msg),
        QueryMsg::Hub(msg) => ports::query_hub(deps, env, msg),
    }
}
