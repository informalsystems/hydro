//! cw-multi-test harness: the real control center, the Hub vault, the hATOM port adapter, a basic
//! adapter (as a Tracked deployment venue) and a mock hATOM contract, with a small tokenfactory
//! module for the vault's shares. Used by this crate's integration tests and, through the
//! `multitest` feature, by the contracts that call the vault (the hATOM lock).

use cosmwasm_schema::cw_serde;
use cosmwasm_std::{
    testing::{MockApi, MockStorage},
    to_json_binary, Addr, Api, BankMsg, Binary, BlockInfo, Coin, CustomMsg, CustomQuery, Decimal,
    Decimal256, Deps, DepsMut, Empty, Env, MessageInfo, Querier, Response, StdError, StdResult,
    Storage, Uint128, Uint256,
};
use cw_multi_test::{
    error::{bail, AnyResult},
    App, AppBuilder, AppResponse, BankKeeper, BankSudo, ContractWrapper, CosmosRouter, Executor,
    Module, WasmKeeper,
};
use cw_storage_plus::Item;
use hatom_port_adapter_cosmoshub::fee::FeeCurve;
use interface::{
    inflow_control_center::{
        ExecuteMsg as CcExecuteMsg, PoolInfoResponse as CcPoolInfo, QueryMsg as CcQueryMsg,
    },
    inflow_vault::{
        AllocationMode, ConfigResponse as VaultConfigResponse, DeploymentTracking, ExecuteMsg,
        QueryMsg,
    },
};
use serde::de::DeserializeOwned;
use token_bindings::{FullDenomResponse, TokenFactoryMsg, TokenFactoryQuery};

use crate::{
    error::ContractError,
    msg::{DenomMetadata, InstantiateMsg},
};

pub const ATOM: &str = "uatom";
pub const HATOM: &str = "factory/hatom/uhatom";
pub const SUBDENOM: &str = "inflow_atom_ushare";

// ========== TOKENFACTORY MODULE ==========

/// Creates `factory/{creator}/{subdenom}` denoms, mints with a bank sudo, burns from the sender.
pub struct TokenFactoryModule;

impl Module for TokenFactoryModule {
    type ExecT = TokenFactoryMsg;
    type QueryT = TokenFactoryQuery;
    type SudoT = Empty;

    fn execute<ExecC, QueryC>(
        &self,
        api: &dyn Api,
        storage: &mut dyn Storage,
        router: &dyn CosmosRouter<ExecC = ExecC, QueryC = QueryC>,
        block: &BlockInfo,
        sender: Addr,
        msg: TokenFactoryMsg,
    ) -> AnyResult<AppResponse>
    where
        ExecC: CustomMsg + DeserializeOwned + 'static,
        QueryC: CustomQuery + DeserializeOwned + 'static,
    {
        match msg {
            TokenFactoryMsg::CreateDenom { .. } | TokenFactoryMsg::SetMetadata { .. } => {
                Ok(AppResponse::default())
            }
            TokenFactoryMsg::MintTokens {
                denom,
                amount,
                mint_to_address,
            } => router.sudo(
                api,
                storage,
                block,
                BankSudo::Mint {
                    to_address: mint_to_address,
                    amount: vec![Coin::new(amount, denom)],
                }
                .into(),
            ),
            TokenFactoryMsg::BurnTokens {
                denom,
                amount,
                burn_from_address: None,
            } => router.execute(
                api,
                storage,
                block,
                sender,
                BankMsg::Burn {
                    amount: vec![Coin::new(amount, denom)],
                }
                .into(),
            ),
            other => bail!("unsupported tokenfactory message: {other:?}"),
        }
    }

    fn query(
        &self,
        _api: &dyn Api,
        _storage: &dyn Storage,
        _querier: &dyn Querier,
        _block: &BlockInfo,
        request: TokenFactoryQuery,
    ) -> AnyResult<Binary> {
        match request {
            TokenFactoryQuery::FullDenom {
                creator_addr,
                subdenom,
            } => Ok(to_json_binary(&FullDenomResponse {
                denom: format!("factory/{creator_addr}/{subdenom}"),
            })?),
            other => bail!("unsupported tokenfactory query: {other:?}"),
        }
    }

    fn sudo<ExecC, QueryC>(
        &self,
        _api: &dyn Api,
        _storage: &mut dyn Storage,
        _router: &dyn CosmosRouter<ExecC = ExecC, QueryC = QueryC>,
        _block: &BlockInfo,
        _msg: Empty,
    ) -> AnyResult<AppResponse>
    where
        ExecC: CustomMsg + DeserializeOwned + 'static,
        QueryC: CustomQuery + DeserializeOwned + 'static,
    {
        bail!("no sudo")
    }
}

// ========== MOCK hATOM ==========

/// hATOM stand-in: a rate, and `MintFromNative` paid from a pre-funded hATOM stock, net of a
/// fixed imbalance fee.
pub mod mock_hatom {
    use super::*;

    #[cw_serde]
    pub struct State {
        pub rate: Decimal,
        pub mint_fee: Decimal,
        pub paused: bool,
    }

    pub const STATE: Item<State> = Item::new("state");

    #[derive(serde::Serialize)]
    pub struct MockConfig {
        pub denom: String,
        pub admin: String,
        pub fee_bps: u32,
    }

    #[cw_serde]
    pub struct InstantiateMsg {
        pub rate: Decimal,
        pub mint_fee: Decimal,
    }

    #[cw_serde]
    pub enum ExecuteMsg {
        MintFromNative {
            validator: Option<String>,
            recipient: Option<String>,
            max_legs: Option<u32>,
            min_out: Option<Uint128>,
        },
        SetRate {
            rate: Decimal,
        },
        SetPaused {
            paused: bool,
        },
    }

    #[cw_serde]
    pub enum QueryMsg {
        Config {},
        State {},
        Rate {},
        SimulateMintNative {
            amount: Uint128,
            validator: Option<String>,
            max_legs: Option<u32>,
        },
    }

    fn minted(state: &State, amount: Uint128) -> StdResult<Uint128> {
        if state.paused {
            return Err(StdError::generic_err("paused"));
        }
        let gross = amount
            .checked_div_floor(state.rate)
            .map_err(|e| StdError::generic_err(e.to_string()))?;
        let minted = gross.mul_floor(Decimal::one() - state.mint_fee);
        if minted.is_zero() {
            return Err(StdError::generic_err("nothing to mint"));
        }
        Ok(minted)
    }

    pub fn instantiate(
        deps: DepsMut,
        _env: Env,
        _info: MessageInfo,
        msg: InstantiateMsg,
    ) -> StdResult<Response> {
        STATE.save(
            deps.storage,
            &State {
                rate: msg.rate,
                mint_fee: msg.mint_fee,
                paused: false,
            },
        )?;
        Ok(Response::new())
    }

    pub fn execute(
        deps: DepsMut,
        _env: Env,
        info: MessageInfo,
        msg: ExecuteMsg,
    ) -> StdResult<Response> {
        let mut state = STATE.load(deps.storage)?;
        match msg {
            ExecuteMsg::MintFromNative {
                recipient, min_out, ..
            } => {
                let atom = cw_utils::must_pay(&info, ATOM)
                    .map_err(|e| StdError::generic_err(e.to_string()))?;
                let minted = minted(&state, atom)?;
                if minted < min_out.unwrap_or_default() {
                    return Err(StdError::generic_err("below minimum"));
                }
                let to = recipient.unwrap_or_else(|| info.sender.to_string());
                Ok(Response::new().add_message(BankMsg::Send {
                    to_address: to,
                    amount: vec![Coin::new(minted, HATOM)],
                }))
            }
            ExecuteMsg::SetRate { rate } => {
                state.rate = rate;
                STATE.save(deps.storage, &state)?;
                Ok(Response::new())
            }
            ExecuteMsg::SetPaused { paused } => {
                state.paused = paused;
                STATE.save(deps.storage, &state)?;
                Ok(Response::new())
            }
        }
    }

    pub fn query(deps: Deps, _env: Env, msg: QueryMsg) -> StdResult<Binary> {
        let state = STATE.load(deps.storage)?;
        match msg {
            // More fields than the port reads, as the real contract's config has.
            QueryMsg::Config {} => to_json_binary(&MockConfig {
                denom: HATOM.to_string(),
                admin: "admin".to_string(),
                fee_bps: 0,
            }),
            QueryMsg::State {} => to_json_binary(&interface::h_token::HTokenStateResponse {
                bond_denom: ATOM.to_string(),
            }),
            QueryMsg::Rate {} => to_json_binary(&interface::h_token::HTokenRateResponse {
                exchange_rate: Decimal256::from(state.rate),
                holders_value: Uint256::zero(),
                supply: Uint128::zero(),
            }),
            QueryMsg::SimulateMintNative { amount, .. } => {
                to_json_binary(&interface::h_token::HTokenMintSimulation {
                    minted: minted(&state, amount)?,
                    imbalance_fee: Uint128::zero(),
                    imbalance_rebate: Uint128::zero(),
                    allocation: vec![],
                })
            }
        }
    }
}

// ========== SETUP ==========

pub type TestApp = App<
    BankKeeper,
    MockApi,
    MockStorage,
    TokenFactoryModule,
    WasmKeeper<TokenFactoryMsg, TokenFactoryQuery>,
>;

pub struct Suite {
    pub app: TestApp,
    pub admin: Addr,
    pub user: Addr,
    pub lock: Addr,
    pub control_center: Addr,
    pub vault: Addr,
    pub hatom: Addr,
    pub port: Addr,
    pub tracked_adapter: Addr,
    /// The port adapter's fee recipient.
    pub fee_recipient: Addr,
    pub shares_denom: String,
}

pub const PORT_ADAPTER: &str = "hatom-port";
pub const TRACKED_ADAPTER: &str = "tracked-venue";

/// The spec's placeholder curve, against a reference of 1,000,000 uatom.
pub fn fee_curve() -> FeeCurve {
    FeeCurve {
        reference: Uint128::new(1_000_000),
        target: Decimal::percent(10),
        band: Decimal::percent(5),
        slope: Decimal::percent(50),
        max_fee: Decimal::percent(5),
    }
}

impl Suite {
    pub fn new(rate: Decimal, mint_fee: Decimal) -> Self {
        let mut app: TestApp = AppBuilder::new_custom()
            .with_custom(TokenFactoryModule)
            .with_wasm(WasmKeeper::new())
            .build(|_, _, _| {});

        let admin = app.api().addr_make("admin");
        let user = app.api().addr_make("user");
        let lock = app.api().addr_make("lock");
        let issuer = app.api().addr_make("issuer");
        let fee_recipient = app.api().addr_make("fee_recipient");

        app.sudo(
            BankSudo::Mint {
                to_address: user.to_string(),
                amount: vec![
                    Coin::new(1_000_000u128, ATOM),
                    Coin::new(1_000_000u128, HATOM),
                ],
            }
            .into(),
        )
        .unwrap();
        app.sudo(
            BankSudo::Mint {
                to_address: lock.to_string(),
                amount: vec![Coin::new(1_000_000u128, HATOM)],
            }
            .into(),
        )
        .unwrap();
        app.sudo(
            BankSudo::Mint {
                to_address: issuer.to_string(),
                amount: vec![Coin::new(10_000_000u128, HATOM)],
            }
            .into(),
        )
        .unwrap();
        app.sudo(
            BankSudo::Mint {
                to_address: admin.to_string(),
                amount: vec![Coin::new(1_000_000u128, HATOM)],
            }
            .into(),
        )
        .unwrap();

        // Code
        let cc_code = app.store_code(Box::new(ContractWrapper::new_with_empty(
            control_center::contract::execute,
            control_center::contract::instantiate,
            control_center::contract::query,
        )));
        let vault_code = app.store_code(Box::new(
            ContractWrapper::new(
                crate::contract::execute,
                crate::contract::instantiate,
                crate::contract::query,
            )
            .with_reply(crate::contract::reply)
            .with_migrate(crate::migration::migrate::migrate),
        ));
        let hatom_code = app.store_code(Box::new(ContractWrapper::new_with_empty(
            mock_hatom::execute,
            mock_hatom::instantiate,
            mock_hatom::query,
        )));
        let port_code = app.store_code(Box::new(ContractWrapper::new_with_empty(
            hatom_port_adapter_cosmoshub::contract::execute,
            hatom_port_adapter_cosmoshub::contract::instantiate,
            hatom_port_adapter_cosmoshub::contract::query,
        )));
        let basic_code = app.store_code(Box::new(ContractWrapper::new_with_empty(
            basic_adapter_cosmoshub::contract::execute,
            basic_adapter_cosmoshub::contract::instantiate,
            basic_adapter_cosmoshub::contract::query,
        )));

        // Control center, then the vault, then link them.
        let control_center = app
            .instantiate_contract(
                cc_code,
                admin.clone(),
                &control_center::msg::InstantiateMsg {
                    deposit_cap: Uint128::new(100_000_000),
                    whitelist: vec![admin.to_string()],
                    subvaults: vec![],
                    fee_config: None,
                },
                &[],
                "control center",
                None,
            )
            .unwrap();
        let vault = app
            .instantiate_contract(
                vault_code,
                admin.clone(),
                &InstantiateMsg {
                    deposit_denom: ATOM.to_string(),
                    subdenom: SUBDENOM.to_string(),
                    token_metadata: DenomMetadata {
                        exponent: 6,
                        display: "inflow_atom_share".to_string(),
                        name: "Inflow ATOM share".to_string(),
                        description: "test".to_string(),
                        symbol: "IATOM".to_string(),
                        uri: None,
                        uri_hash: None,
                    },
                    control_center_contract: control_center.to_string(),
                    token_info_provider_contract: None,
                    whitelist: vec![admin.to_string()],
                    max_withdrawals_per_user: 10,
                },
                &[],
                "vault",
                Some(admin.to_string()),
            )
            .unwrap();
        app.execute_contract(
            admin.clone(),
            control_center.clone(),
            &CcExecuteMsg::AddSubvault {
                address: vault.to_string(),
            },
            &[],
        )
        .unwrap();

        // hATOM, funded with a stock to "mint" from.
        let hatom = app
            .instantiate_contract(
                hatom_code,
                admin.clone(),
                &mock_hatom::InstantiateMsg { rate, mint_fee },
                &[],
                "hatom",
                None,
            )
            .unwrap();
        app.send_tokens(issuer, hatom.clone(), &[Coin::new(10_000_000u128, HATOM)])
            .unwrap();

        // The port adapter (vault = its depositor) and a Tracked deployment venue.
        let port = app
            .instantiate_contract(
                port_code,
                admin.clone(),
                &hatom_port_adapter_cosmoshub::msg::InstantiateMsg {
                    admins: vec![admin.to_string()],
                    depositor: Some(vault.to_string()),
                    hatom_contract: hatom.to_string(),
                    fee_curve: fee_curve(),
                    fee_recipient: fee_recipient.to_string(),
                    operator: None,
                    reference_limits: hatom_port_adapter_cosmoshub::fee::ReferenceLimits {
                        max_step: Decimal::percent(25),
                        min_interval_seconds: 86_400,
                    },
                },
                &[],
                "hatom port",
                None,
            )
            .unwrap();
        let tracked_adapter = app
            .instantiate_contract(
                basic_code,
                admin.clone(),
                &basic_adapter_cosmoshub::msg::InstantiateMsg {
                    admins: vec![admin.to_string()],
                    initial_depositors: vec![vault.to_string()],
                },
                &[],
                "tracked venue",
                None,
            )
            .unwrap();

        let shares_denom = app
            .wrap()
            .query_wasm_smart::<VaultConfigResponse>(&vault, &QueryMsg::Config {})
            .unwrap()
            .config
            .vault_shares_denom;

        let mut suite = Suite {
            app,
            admin,
            user,
            lock,
            control_center,
            vault,
            hatom,
            port,
            tracked_adapter,
            fee_recipient,
            shares_denom,
        };

        for (name, address, tracking) in [
            (
                PORT_ADAPTER,
                suite.port.clone(),
                DeploymentTracking::NotTracked,
            ),
            (
                TRACKED_ADAPTER,
                suite.tracked_adapter.clone(),
                DeploymentTracking::Tracked,
            ),
        ] {
            suite
                .execute(
                    &suite.admin.clone(),
                    ExecuteMsg::RegisterAdapter {
                        name: name.to_string(),
                        address: address.to_string(),
                        description: None,
                        allocation_mode: AllocationMode::Manual,
                        deployment_tracking: tracking,
                    },
                    &[],
                )
                .unwrap();
        }
        suite
    }

    pub fn execute(
        &mut self,
        sender: &Addr,
        msg: ExecuteMsg,
        funds: &[Coin],
    ) -> AnyResult<AppResponse> {
        self.app
            .execute_contract(sender.clone(), self.vault.clone(), &msg, funds)
    }

    pub fn query<T: DeserializeOwned>(&self, msg: QueryMsg) -> StdResult<T> {
        self.app.wrap().query_wasm_smart(&self.vault, &msg)
    }

    pub fn register_port(&mut self, allowed_depositor: Option<&Addr>) {
        let admin = self.admin.clone();
        self.execute(
            &admin,
            ExecuteMsg::RegisterPort {
                denom: HATOM.to_string(),
                adapter: PORT_ADAPTER.to_string(),
                max: Uint128::new(5_000_000),
                allowed_depositor: allowed_depositor.map(|a| a.to_string()),
            },
            &[],
        )
        .unwrap();
    }

    pub fn enable_port(&mut self, allowed_depositor: Option<&Addr>, max: u128) {
        let admin = self.admin.clone();
        self.execute(
            &admin,
            ExecuteMsg::UpdatePort {
                denom: HATOM.to_string(),
                max: Uint128::new(max),
                allowed_depositor: allowed_depositor.map(|a| a.to_string()),
                entry_enabled: true,
                exit_enabled: true,
            },
            &[],
        )
        .unwrap();
    }

    pub fn balance(&self, address: &Addr, denom: &str) -> u128 {
        self.app
            .wrap()
            .query_balance(address, denom)
            .unwrap()
            .amount
            .u128()
    }

    pub fn pool(&self) -> CcPoolInfo {
        self.app
            .wrap()
            .query_wasm_smart(&self.control_center, &CcQueryMsg::PoolInfo {})
            .unwrap()
    }

    pub fn deployed_amount(&self) -> u128 {
        self.app
            .wrap()
            .query_wasm_smart::<Uint128>(&self.control_center, &CcQueryMsg::DeployedAmount {})
            .unwrap()
            .u128()
    }

    pub fn set_rate(&mut self, rate: Decimal) {
        let admin = self.admin.clone();
        let hatom = self.hatom.clone();
        self.app
            .execute_contract(admin, hatom, &mock_hatom::ExecuteMsg::SetRate { rate }, &[])
            .unwrap();
    }

    /// Sets the port adapter's fee curve reference (the rest of `fee_curve()` unchanged).
    pub fn set_fee_reference(&mut self, reference: u128) {
        let admin = self.admin.clone();
        let port = self.port.clone();
        self.app
            .execute_contract(
                admin,
                port,
                &hatom_port_adapter_cosmoshub::msg::ExecuteMsg::CustomAction(
                    hatom_port_adapter_cosmoshub::msg::HatomPortAdapterMsg::UpdateFeeCurve {
                        fee_curve: FeeCurve {
                            reference: Uint128::new(reference),
                            ..fee_curve()
                        },
                    },
                ),
                &[],
            )
            .unwrap();
    }

    pub fn deposit_atom(&mut self, amount: u128) {
        let user = self.user.clone();
        self.execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(amount, ATOM)],
        )
        .unwrap();
    }
}

pub fn contract_error(err: cw_multi_test::error::AnyError) -> ContractError {
    err.downcast::<ContractError>()
        .unwrap_or_else(|e| panic!("not a vault error: {e:?}"))
}

pub fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}
