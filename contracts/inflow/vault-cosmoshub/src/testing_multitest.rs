//! Integration tests in cw-multi-test: the real control center, the Hub vault, the hATOM port
//! adapter, a basic adapter (as a Tracked deployment venue) and a mock hATOM contract, with a
//! small tokenfactory module for the vault's shares.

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
    inflow_adapter::AdapterInterfaceMsg,
    inflow_control_center::{
        ExecuteMsg as CcExecuteMsg, PoolInfoResponse as CcPoolInfo, QueryMsg as CcQueryMsg,
    },
    inflow_vault::{
        AllocationMode, Config as VaultConfig, ConfigResponse as VaultConfigResponse,
        DeploymentTracking, ExecuteMsg as BaseExecuteMsg, QueryMsg as BaseQueryMsg,
    },
};
use serde::de::DeserializeOwned;
use token_bindings::{FullDenomResponse, TokenFactoryMsg, TokenFactoryQuery};

use crate::{
    error::ContractError,
    msg::{
        DenomMetadata, DryRunDepositInDenomResponse, DryRunWithdrawInDenomResponse, ExecuteMsg,
        HubExecuteMsg, HubQueryMsg, InstantiateMsg, MaxWithdrawInDenomResponse,
        PortHoldingsResponse, QueryMsg,
    },
};

const ATOM: &str = "uatom";
const HATOM: &str = "factory/hatom/uhatom";
const SUBDENOM: &str = "inflow_atom_ushare";

// ========== TOKENFACTORY MODULE ==========

/// Creates `factory/{creator}/{subdenom}` denoms, mints with a bank sudo, burns from the sender.
struct TokenFactoryModule;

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
mod mock_hatom {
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

type TestApp = App<
    BankKeeper,
    MockApi,
    MockStorage,
    TokenFactoryModule,
    WasmKeeper<TokenFactoryMsg, TokenFactoryQuery>,
>;

struct Suite {
    app: TestApp,
    admin: Addr,
    user: Addr,
    lock: Addr,
    control_center: Addr,
    vault: Addr,
    hatom: Addr,
    port: Addr,
    tracked_adapter: Addr,
    shares_denom: String,
}

const PORT_ADAPTER: &str = "hatom-port";
const TRACKED_ADAPTER: &str = "tracked-venue";

fn fee_curve() -> FeeCurve {
    FeeCurve {
        target: Decimal::percent(10),
        band: Decimal::percent(5),
        slope: Decimal::percent(50),
        max_fee: Decimal::percent(5),
    }
}

impl Suite {
    fn new(rate: Decimal, mint_fee: Decimal) -> Self {
        let mut app: TestApp = AppBuilder::new_custom()
            .with_custom(TokenFactoryModule)
            .with_wasm(WasmKeeper::new())
            .build(|_, _, _| {});

        let admin = app.api().addr_make("admin");
        let user = app.api().addr_make("user");
        let lock = app.api().addr_make("lock");
        let issuer = app.api().addr_make("issuer");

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
                crate::entry::execute,
                crate::contract::instantiate,
                crate::entry::query,
            )
            .with_reply(crate::contract::reply),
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
            .query_wasm_smart::<VaultConfigResponse>(&vault, &BaseQueryMsg::Config {})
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
                .base(
                    &suite.admin.clone(),
                    BaseExecuteMsg::RegisterAdapter {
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

    fn base(
        &mut self,
        sender: &Addr,
        msg: BaseExecuteMsg,
        funds: &[Coin],
    ) -> AnyResult<AppResponse> {
        self.app.execute_contract(
            sender.clone(),
            self.vault.clone(),
            &ExecuteMsg::Base(msg),
            funds,
        )
    }

    fn hub(&mut self, sender: &Addr, msg: HubExecuteMsg, funds: &[Coin]) -> AnyResult<AppResponse> {
        self.app.execute_contract(
            sender.clone(),
            self.vault.clone(),
            &ExecuteMsg::Hub(msg),
            funds,
        )
    }

    fn hub_query<T: DeserializeOwned>(&self, msg: HubQueryMsg) -> StdResult<T> {
        self.app
            .wrap()
            .query_wasm_smart(&self.vault, &QueryMsg::Hub(msg))
    }

    fn register_port(&mut self, allowed_depositor: Option<&Addr>) {
        let admin = self.admin.clone();
        self.hub(
            &admin,
            HubExecuteMsg::RegisterPort {
                denom: HATOM.to_string(),
                adapter: PORT_ADAPTER.to_string(),
                max: Uint128::new(5_000_000),
                allowed_depositor: allowed_depositor.map(|a| a.to_string()),
            },
            &[],
        )
        .unwrap();
    }

    fn enable_port(&mut self, allowed_depositor: Option<&Addr>, max: u128) {
        let admin = self.admin.clone();
        self.hub(
            &admin,
            HubExecuteMsg::UpdatePort {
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

    fn balance(&self, address: &Addr, denom: &str) -> u128 {
        self.app
            .wrap()
            .query_balance(address, denom)
            .unwrap()
            .amount
            .u128()
    }

    fn pool(&self) -> CcPoolInfo {
        self.app
            .wrap()
            .query_wasm_smart(&self.control_center, &CcQueryMsg::PoolInfo {})
            .unwrap()
    }

    fn deployed_amount(&self) -> u128 {
        self.app
            .wrap()
            .query_wasm_smart::<Uint128>(&self.control_center, &CcQueryMsg::DeployedAmount {})
            .unwrap()
            .u128()
    }

    fn set_rate(&mut self, rate: Decimal) {
        let admin = self.admin.clone();
        let hatom = self.hatom.clone();
        self.app
            .execute_contract(admin, hatom, &mock_hatom::ExecuteMsg::SetRate { rate }, &[])
            .unwrap();
    }

    fn deposit_atom(&mut self, amount: u128) {
        let user = self.user.clone();
        self.base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(amount, ATOM)],
        )
        .unwrap();
    }
}

fn contract_error(err: cw_multi_test::error::AnyError) -> ContractError {
    err.downcast::<ContractError>()
        .unwrap_or_else(|e| panic!("not a vault error: {e:?}"))
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

// ========== TESTS ==========

#[test]
fn atom_deposit_and_withdraw_unchanged_with_a_disabled_port() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);

    suite.deposit_atom(100_000);
    assert_eq!(
        suite.balance(&suite.user.clone(), &suite.shares_denom.clone()),
        100_000
    );
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);

    let user = suite.user.clone();
    let shares = suite.shares_denom.clone();
    let atom_before = suite.balance(&user, ATOM);
    suite
        .base(
            &user,
            BaseExecuteMsg::Withdraw { on_behalf_of: None },
            &[Coin::new(40_000u128, shares.as_str())],
        )
        .unwrap();
    assert_eq!(suite.balance(&user, ATOM), atom_before + 40_000);
}

#[test]
fn port_is_disabled_when_registered() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.deposit_atom(100_000);
    let user = suite.user.clone();

    let err = suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, HATOM)],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortEntryDisabled { .. }
    ));

    let shares = suite.shares_denom.clone();
    let err = suite
        .hub(
            &user,
            HubExecuteMsg::WithdrawInDenom {
                denom: HATOM.to_string(),
                on_behalf_of: None,
            },
            &[Coin::new(1_000u128, shares.as_str())],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortExitDisabled { .. }
    ));
}

#[test]
fn unregistered_denom_deposit_is_refused() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    let user = suite.user.clone();
    // No port registered: hATOM is just another denom, refused as before.
    let err = suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, HATOM)],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PaymentError(_)
    ));
}

#[test]
fn unauthorized_depositor_is_refused_and_the_allowed_one_deposits() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    let lock = suite.lock.clone();
    suite.register_port(Some(&lock));
    suite.enable_port(Some(&lock), 5_000_000);
    suite.deposit_atom(1_000_000);

    let user = suite.user.clone();
    let err = suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, HATOM)],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortDepositorNotAllowed { .. }
    ));

    // The allowed depositor deposits on its own behalf; 8,000 hATOM at 1.25 = 10,000 ATOM,
    // within the band (share ~1%): no fee, shares 1:1 with the value.
    suite
        .base(
            &lock,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(8_000u128, HATOM)],
        )
        .unwrap();
    let shares = suite.shares_denom.clone();
    assert_eq!(suite.balance(&lock, &shares), 10_000);
    assert_eq!(suite.balance(&suite.port.clone(), HATOM), 8_000);
    assert_eq!(suite.pool().total_pool_value.u128(), 1_010_000);
}

#[test]
fn hatom_quote_and_release_from_holdings() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.enable_port(None, 5_000_000);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let shares_denom = suite.shares_denom.clone();

    let dry: DryRunDepositInDenomResponse = suite
        .hub_query(HubQueryMsg::DryRunDepositInDenom {
            denom: HATOM.to_string(),
            amount: Uint128::new(40_000),
        })
        .unwrap();
    assert_eq!(dry.value.u128(), 50_000);
    assert_eq!(dry.fee.u128(), 0);

    let shares_before = suite.balance(&user, &shares_denom);
    suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(40_000u128, HATOM)],
        )
        .unwrap();
    let minted = suite.balance(&user, &shares_denom) - shares_before;
    assert_eq!(minted, dry.shares.u128());

    // Exit 20,000 shares (20,000 ATOM of value) in hATOM: 16,000 hATOM from the port's holdings,
    // no ATOM sent along.
    let quote: DryRunWithdrawInDenomResponse = suite
        .hub_query(HubQueryMsg::DryRunWithdrawInDenom {
            denom: HATOM.to_string(),
            shares: Uint128::new(20_000),
        })
        .unwrap();
    assert_eq!(quote.amount.u128(), 16_000);
    assert_eq!(quote.base_needed.u128(), 0);

    let hatom_before = suite.balance(&user, HATOM);
    let vault_atom_before = suite.balance(&suite.vault.clone(), ATOM);
    suite
        .hub(
            &user,
            HubExecuteMsg::WithdrawInDenom {
                denom: HATOM.to_string(),
                on_behalf_of: None,
            },
            &[Coin::new(20_000u128, shares_denom.as_str())],
        )
        .unwrap();
    assert_eq!(suite.balance(&user, HATOM), hatom_before + 16_000);
    assert_eq!(suite.balance(&suite.port.clone(), HATOM), 24_000);
    assert_eq!(suite.balance(&suite.vault.clone(), ATOM), vault_atom_before);
    assert_eq!(suite.pool().total_pool_value.u128(), 1_030_000);
}

#[test]
fn hatom_exit_mints_the_shortfall_with_vault_atom() {
    // 1% imbalance fee on mints, borne by the exiter.
    let mut suite = Suite::new(dec("1.25"), Decimal::percent(1));
    suite.register_port(None);
    suite.enable_port(None, 5_000_000);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let shares_denom = suite.shares_denom.clone();

    // The port holds 4,000 hATOM (5,000 ATOM).
    suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(4_000u128, HATOM)],
        )
        .unwrap();

    // Exit 30,000 ATOM of value: 4,000 hATOM held (5,000) + 25,000 ATOM sent to mint
    // 25,000 / 1.25 x 0.99 = 19,800 hATOM.
    let quote: DryRunWithdrawInDenomResponse = suite
        .hub_query(HubQueryMsg::DryRunWithdrawInDenom {
            denom: HATOM.to_string(),
            shares: Uint128::new(30_000),
        })
        .unwrap();
    assert_eq!(quote.base_needed.u128(), 25_000);
    assert_eq!(quote.amount.u128(), 23_800);

    let hatom_before = suite.balance(&user, HATOM);
    let vault_atom_before = suite.balance(&suite.vault.clone(), ATOM);
    suite
        .hub(
            &user,
            HubExecuteMsg::WithdrawInDenom {
                denom: HATOM.to_string(),
                on_behalf_of: None,
            },
            &[Coin::new(30_000u128, shares_denom.as_str())],
        )
        .unwrap();
    assert_eq!(suite.balance(&user, HATOM), hatom_before + 23_800);
    assert_eq!(
        suite.balance(&suite.vault.clone(), ATOM),
        vault_atom_before - 25_000
    );
    assert_eq!(suite.balance(&suite.port.clone(), HATOM), 0);
    assert_eq!(suite.balance(&suite.port.clone(), ATOM), 0);
    // The vault paid exactly the shares' value: 1,005,000 - 30,000.
    assert_eq!(suite.pool().total_pool_value.u128(), 975_000);
}

#[test]
fn hatom_exit_refused_when_liquid_atom_is_short() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.enable_port(None, 5_000_000);
    suite.deposit_atom(100_000);
    let admin = suite.admin.clone();
    let user = suite.user.clone();
    let shares_denom = suite.shares_denom.clone();

    // Deploy 90,000 ATOM: 10,000 liquid left.
    suite
        .base(
            &admin,
            BaseExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(90_000),
            },
            &[],
        )
        .unwrap();

    let max: MaxWithdrawInDenomResponse = suite
        .hub_query(HubQueryMsg::MaxWithdrawInDenom {
            denom: HATOM.to_string(),
        })
        .unwrap();
    assert_eq!(max.value.u128(), 10_000);
    assert_eq!(max.amount.u128(), 8_000);
    assert_eq!(max.shares.u128(), 10_000);

    let err = suite
        .hub(
            &user,
            HubExecuteMsg::WithdrawInDenom {
                denom: HATOM.to_string(),
                on_behalf_of: None,
            },
            &[Coin::new(20_000u128, shares_denom.as_str())],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::InsufficientBalance { .. }
    ));

    // The maximum goes through.
    suite
        .hub(
            &user,
            HubExecuteMsg::WithdrawInDenom {
                denom: HATOM.to_string(),
                on_behalf_of: None,
            },
            &[Coin::new(10_000u128, shares_denom.as_str())],
        )
        .unwrap();
}

#[test]
fn port_cap_applies_to_user_deposits_only() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.enable_port(None, 10_000);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let admin = suite.admin.clone();

    suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(10_000u128, HATOM)],
        )
        .unwrap();
    let err = suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1u128, HATOM)],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortMaxExceeded { .. }
    ));

    // An operator move into the port is not capped (hATOM from a deployment: 10,000 ATOM out,
    // 5,000 hATOM = 6,250 ATOM back).
    suite
        .base(
            &admin,
            BaseExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(10_000),
            },
            &[],
        )
        .unwrap();
    suite
        .base(
            &admin,
            BaseExecuteMsg::DepositFromDeployment {},
            &[Coin::new(5_000u128, HATOM)],
        )
        .unwrap();
    suite
        .hub(
            &admin,
            HubExecuteMsg::DepositToAdapterInDenom {
                adapter_name: PORT_ADAPTER.to_string(),
                denom: HATOM.to_string(),
                amount: Uint128::new(5_000),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.balance(&suite.port.clone(), HATOM), 15_000);
}

#[test]
fn entry_fee_above_the_band() {
    let mut suite = Suite::new(Decimal::one(), Decimal::zero());
    suite.register_port(None);
    suite.enable_port(None, 5_000_000);
    suite.deposit_atom(100_000);

    // Share before 0, after 50,000 / 150,000 = 1/3. The marginal fee: 0 to 15%, then 0.5 x
    // (s - 15%) up to the 5% cap at 25%. Average over [0, 1/3]:
    // (0.5 x 0.1^2 / 2 + 0.05 x (1/3 - 0.25)) / (1/3) = (0.0025 + 0.0041667) / 0.33333 = 2%.
    let dry: DryRunDepositInDenomResponse = suite
        .hub_query(HubQueryMsg::DryRunDepositInDenom {
            denom: HATOM.to_string(),
            amount: Uint128::new(50_000),
        })
        .unwrap();
    assert_eq!(dry.fee.u128(), 1_000);
    assert_eq!(dry.value.u128(), 49_000);
    // The fee stays with the holders: the new shares are priced on the net value.
    assert_eq!(dry.shares.u128(), 49_000);

    let user = suite.user.clone();
    suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(50_000u128, HATOM)],
        )
        .unwrap();
    let pool = suite.pool();
    assert_eq!(pool.total_pool_value.u128(), 150_000);
    assert_eq!(pool.total_shares_issued.u128(), 149_000);
}

#[test]
fn hatom_in_the_vault_is_valued_at_the_port_rate() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(100_000);
    let admin = suite.admin.clone();

    // Before the port exists, hATOM sent to the vault is not counted.
    suite
        .app
        .send_tokens(
            admin.clone(),
            suite.vault.clone(),
            &[Coin::new(8_000u128, HATOM)],
        )
        .unwrap();
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);

    // Registered (even disabled), it counts at the rate.
    suite.register_port(None);
    assert_eq!(suite.pool().total_pool_value.u128(), 110_000);
    let holdings: PortHoldingsResponse = suite
        .hub_query(HubQueryMsg::PortHoldings {
            denom: HATOM.to_string(),
        })
        .unwrap();
    assert_eq!(holdings.in_vault.u128(), 8_000);
    assert_eq!(holdings.value.u128(), 10_000);

    suite.set_rate(dec("1.5"));
    assert_eq!(suite.pool().total_pool_value.u128(), 112_000);
}

#[test]
fn deployment_paths_in_hatom_adjust_the_deployed_amount_by_value() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.deposit_atom(100_000);
    let admin = suite.admin.clone();

    // The DAO's hATOM (8,000 = 10,000 ATOM) is counted in the deployed amount.
    suite
        .base(
            &admin,
            BaseExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(10_000),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.deployed_amount(), 10_000);

    // It comes back in hATOM: the deployed amount drops by its value, it lands in the vault.
    suite
        .base(
            &admin,
            BaseExecuteMsg::DepositFromDeployment {},
            &[Coin::new(8_000u128, HATOM)],
        )
        .unwrap();
    assert_eq!(suite.deployed_amount(), 0);
    assert_eq!(suite.balance(&suite.vault.clone(), HATOM), 8_000);
    // 90,000 ATOM + 10,000 of hATOM.
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);

    // Into the Tracked venue: deployed amount + 2,500.
    suite
        .hub(
            &admin,
            HubExecuteMsg::DepositToAdapterInDenom {
                adapter_name: TRACKED_ADAPTER.to_string(),
                denom: HATOM.to_string(),
                amount: Uint128::new(2_000),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.deployed_amount(), 2_500);
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);

    // From the Tracked venue to the NotTracked port: tracking types differ, the value moves from
    // the deployed amount to the live valuation.
    suite
        .base(
            &admin,
            BaseExecuteMsg::MoveAdapterFunds {
                from_adapter: TRACKED_ADAPTER.to_string(),
                to_adapter: PORT_ADAPTER.to_string(),
                coin: Coin::new(2_000u128, HATOM),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.deployed_amount(), 0);
    assert_eq!(suite.balance(&suite.port.clone(), HATOM), 2_000);
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);

    // Out of the port and out for deployment again.
    suite
        .hub(
            &admin,
            HubExecuteMsg::WithdrawFromAdapterInDenom {
                adapter_name: PORT_ADAPTER.to_string(),
                denom: HATOM.to_string(),
                amount: Uint128::new(2_000),
            },
            &[],
        )
        .unwrap();
    suite
        .hub(
            &admin,
            HubExecuteMsg::WithdrawForDeploymentInDenom {
                denom: HATOM.to_string(),
                amount: Uint128::new(100_000),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.balance(&suite.vault.clone(), HATOM), 0);
    assert_eq!(suite.deployed_amount(), 10_000);
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);
}

#[test]
fn unregistered_denoms_keep_the_same_tracking_rule() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    let admin = suite.admin.clone();
    // No port: hATOM between a Tracked and a NotTracked adapter is refused, as today.
    let err = suite
        .base(
            &admin,
            BaseExecuteMsg::MoveAdapterFunds {
                from_adapter: TRACKED_ADAPTER.to_string(),
                to_adapter: PORT_ADAPTER.to_string(),
                coin: Coin::new(1u128, HATOM),
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::AdapterTrackingMismatch { .. }
    ));
    let err = suite
        .hub(
            &admin,
            HubExecuteMsg::WithdrawForDeploymentInDenom {
                denom: HATOM.to_string(),
                amount: Uint128::new(1),
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(contract_error(err), ContractError::NoPort { .. }));
}

#[test]
fn a_failing_port_rate_fails_the_pool_info() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.deposit_atom(100_000);
    suite.set_rate(Decimal::zero());

    let err = suite
        .app
        .wrap()
        .query_wasm_smart::<CcPoolInfo>(&suite.control_center, &CcQueryMsg::PoolInfo {})
        .unwrap_err();
    assert!(err.to_string().contains("rate is zero"), "{err}");

    let user = suite.user.clone();
    assert!(suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, ATOM)],
        )
        .is_err());
}

#[test]
fn port_adapter_stays_manual_not_tracked_and_registered() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    let admin = suite.admin.clone();

    for msg in [
        BaseExecuteMsg::UnregisterAdapter {
            name: PORT_ADAPTER.to_string(),
        },
        BaseExecuteMsg::SetAdapterAllocationMode {
            name: PORT_ADAPTER.to_string(),
            allocation_mode: AllocationMode::Automated,
        },
        BaseExecuteMsg::SetAdapterDeploymentTracking {
            name: PORT_ADAPTER.to_string(),
            deployment_tracking: DeploymentTracking::Tracked,
        },
    ] {
        let err = suite.base(&admin, msg, &[]).unwrap_err();
        assert!(matches!(
            contract_error(err),
            ContractError::AdapterUsedByPort { .. }
        ));
    }

    let err = suite
        .base(
            &admin,
            BaseExecuteMsg::SwapDepositDenom {
                new_denom: "uother".to_string(),
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortsRegistered
    ));

    // A Tracked adapter can't be a port.
    let err = suite
        .hub(
            &admin,
            HubExecuteMsg::RegisterPort {
                denom: "uother".to_string(),
                adapter: TRACKED_ADAPTER.to_string(),
                max: Uint128::new(1),
                allowed_depositor: None,
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortAdapterMode { .. }
    ));

    // Unregistering the port needs it empty.
    suite
        .app
        .send_tokens(
            admin.clone(),
            suite.vault.clone(),
            &[Coin::new(1u128, HATOM)],
        )
        .unwrap();
    let err = suite
        .hub(
            &admin,
            HubExecuteMsg::UnregisterPort {
                denom: HATOM.to_string(),
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortDenomStillHeld { .. }
    ));
}

#[test]
fn port_registry_is_whitelisted() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    let user = suite.user.clone();
    let err = suite
        .hub(
            &user,
            HubExecuteMsg::RegisterPort {
                denom: HATOM.to_string(),
                adapter: PORT_ADAPTER.to_string(),
                max: Uint128::new(1),
                allowed_depositor: None,
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(contract_error(err), ContractError::Unauthorized));
}

#[test]
fn release_is_only_for_the_vault() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    let user = suite.user.clone();
    let port = suite.port.clone();
    let err = suite
        .app
        .execute_contract(
            user.clone(),
            port,
            &hatom_port_adapter_cosmoshub::msg::ExecuteMsg::PortAction(
                interface::inflow_port::PortInterfaceMsg::Release {
                    amount: Uint128::new(1),
                    recipient: user.to_string(),
                },
            ),
            &[],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("not registered"));

    // The basic adapter's depositor rules apply to deposits too.
    let err = suite
        .app
        .execute_contract(
            user,
            suite.port.clone(),
            &hatom_port_adapter_cosmoshub::msg::ExecuteMsg::StandardAction(
                AdapterInterfaceMsg::Deposit {},
            ),
            &[Coin::new(1u128, HATOM)],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("not registered"));
}

#[test]
fn vault_config_is_unchanged() {
    let suite = Suite::new(dec("1.25"), Decimal::zero());
    let config: VaultConfig = suite
        .app
        .wrap()
        .query_wasm_smart::<VaultConfigResponse>(&suite.vault, &BaseQueryMsg::Config {})
        .unwrap()
        .config;
    assert_eq!(config.deposit_denom, ATOM);
    assert_eq!(
        config.vault_shares_denom,
        format!("factory/{}/{SUBDENOM}", suite.vault)
    );
}
