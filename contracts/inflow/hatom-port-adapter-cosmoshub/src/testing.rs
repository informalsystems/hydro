use cosmwasm_std::{
    from_json,
    testing::{message_info, mock_dependencies, mock_env, MockApi, MockQuerier, MockStorage},
    to_json_binary, Addr, BankMsg, Coin, ContractResult, CosmosMsg, Decimal, Decimal256, OwnedDeps,
    SystemResult, Uint128, Uint256, WasmMsg, WasmQuery,
};
use interface::h_token::{
    HTokenExecuteMsg, HTokenMintSimulation, HTokenQueryMsg, HTokenRateResponse, HTokenStateResponse,
};

use crate::{
    contract::{execute, instantiate, query},
    error::ContractError,
    fee::{FeeCurve, ReferenceLimits},
    msg::{
        AdapterInterfaceMsg, AdapterInterfaceQueryMsg, AvailableAmountResponse,
        DepositorPositionResponse, ExecuteMsg, HatomPortAdapterMsg, InstantiateMsg,
        MaxExitResponse, PortInterfaceMsg, PortInterfaceQueryMsg, PortRateResponse, QueryMsg,
        QuoteEntryResponse, QuoteExitResponse,
    },
};

const HATOM_DENOM: &str = "factory/hatom/uhatom";
const ATOM: &str = "uatom";

type Deps = OwnedDeps<MockStorage, MockApi, MockQuerier>;

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn curve() -> FeeCurve {
    FeeCurve {
        reference: Uint128::new(1_000_000),
        target: Decimal::percent(10),
        band: Decimal::percent(5),
        slope: Decimal::percent(50),
        max_fee: Decimal::percent(5),
    }
}

fn limits() -> ReferenceLimits {
    ReferenceLimits {
        max_step: Decimal::percent(25),
        min_interval_seconds: 86_400,
    }
}

struct Ctx {
    deps: Deps,
    admin: Addr,
    vault: Addr,
    hatom: Addr,
}

/// hATOM mock: rate, and mints `amount / rate x (1 - fee)`.
fn mock_hatom(deps: &mut Deps, hatom: Addr, rate: Decimal, mint_fee: Decimal) {
    deps.querier.update_wasm(move |query| match query {
        WasmQuery::Smart { contract_addr, msg } if contract_addr == hatom.as_str() => {
            let response = match from_json::<HTokenQueryMsg>(msg).unwrap() {
                HTokenQueryMsg::Config {} => {
                    to_json_binary(&serde_json_value(HATOM_DENOM)).unwrap()
                }
                HTokenQueryMsg::State {} => to_json_binary(&HTokenStateResponse {
                    bond_denom: ATOM.to_string(),
                })
                .unwrap(),
                HTokenQueryMsg::Rate {} => to_json_binary(&HTokenRateResponse {
                    exchange_rate: Decimal256::from(rate),
                    holders_value: Uint256::zero(),
                    supply: Uint128::zero(),
                })
                .unwrap(),
                HTokenQueryMsg::SimulateMintNative { amount, .. } => {
                    let minted = amount
                        .checked_div_floor(rate)
                        .unwrap()
                        .mul_floor(Decimal::one() - mint_fee);
                    to_json_binary(&HTokenMintSimulation {
                        minted,
                        imbalance_fee: Uint128::zero(),
                        imbalance_rebate: Uint128::zero(),
                        allocation: vec![],
                    })
                    .unwrap()
                }
            };
            SystemResult::Ok(ContractResult::Ok(response))
        }
        _ => panic!("unexpected query {query:?}"),
    });
}

/// The real hATOM config has more fields than the port reads.
fn serde_json_value(denom: &str) -> impl serde::Serialize {
    #[derive(serde::Serialize)]
    struct Config<'a> {
        denom: &'a str,
        admin: &'a str,
        fee_bps: u32,
    }
    Config {
        denom: Box::leak(denom.to_string().into_boxed_str()),
        admin: "admin",
        fee_bps: 0,
    }
}

impl Ctx {
    fn new(rate: &str, mint_fee: Decimal) -> Self {
        Self::with_operator(rate, mint_fee, None)
    }

    fn with_operator(rate: &str, mint_fee: Decimal, operator: Option<&str>) -> Self {
        let mut deps = mock_dependencies();
        let operator = operator.map(|name| deps.api.addr_make(name).to_string());
        let admin = deps.api.addr_make("admin");
        let vault = deps.api.addr_make("vault");
        let hatom = deps.api.addr_make("hatom");
        let fee_recipient = deps.api.addr_make("fee_recipient");
        mock_hatom(&mut deps, hatom.clone(), dec(rate), mint_fee);
        instantiate(
            deps.as_mut(),
            mock_env(),
            message_info(&admin, &[]),
            InstantiateMsg {
                admins: vec![admin.to_string()],
                depositor: Some(vault.to_string()),
                hatom_contract: hatom.to_string(),
                fee_curve: curve(),
                fee_recipient: fee_recipient.to_string(),
                operator,
                reference_limits: limits(),
            },
        )
        .unwrap();
        Ctx {
            deps,
            admin,
            vault,
            hatom,
        }
    }

    fn hold(&mut self, hatom: u128) {
        self.deps.querier.bank.update_balance(
            mock_env().contract.address,
            vec![Coin::new(hatom, HATOM_DENOM)],
        );
    }

    fn port_query<T: serde::de::DeserializeOwned>(&self, msg: PortInterfaceQueryMsg) -> T {
        from_json(query(self.deps.as_ref(), mock_env(), QueryMsg::PortQuery(msg)).unwrap()).unwrap()
    }

    fn standard_query<T: serde::de::DeserializeOwned>(&self, msg: AdapterInterfaceQueryMsg) -> T {
        from_json(query(self.deps.as_ref(), mock_env(), QueryMsg::StandardQuery(msg)).unwrap())
            .unwrap()
    }

    fn config(&self) -> crate::state::Config {
        self.standard_query::<crate::msg::ConfigResponse>(AdapterInterfaceQueryMsg::Config {})
            .config
    }

    fn custom(
        &mut self,
        sender: &Addr,
        env: &cosmwasm_std::Env,
        msg: HatomPortAdapterMsg,
    ) -> Result<cosmwasm_std::Response, ContractError> {
        execute(
            self.deps.as_mut(),
            env.clone(),
            message_info(sender, &[]),
            ExecuteMsg::CustomAction(msg),
        )
    }

    fn update_reference(
        &mut self,
        sender: &Addr,
        env: &cosmwasm_std::Env,
        reference: u128,
    ) -> Result<cosmwasm_std::Response, ContractError> {
        self.custom(
            sender,
            env,
            HatomPortAdapterMsg::UpdateReference {
                reference: Uint128::new(reference),
            },
        )
    }

    fn release(
        &mut self,
        sender: &Addr,
        amount: u128,
        funds: &[Coin],
    ) -> Result<cosmwasm_std::Response, ContractError> {
        let recipient = self.deps.api.addr_make("user");
        execute(
            self.deps.as_mut(),
            mock_env(),
            message_info(sender, funds),
            ExecuteMsg::PortAction(PortInterfaceMsg::Release {
                amount: Uint128::new(amount),
                recipient: recipient.to_string(),
            }),
        )
    }
}

// ========== FEE CURVE ==========

fn fee(c: &FeeCurve, entry: u128, held: u128) -> u128 {
    c.entry_fee(Uint128::new(entry), Uint128::new(held))
        .unwrap()
        .u128()
}

#[test]
fn fee_is_zero_within_the_band() {
    let c = curve();
    assert_eq!(c.marginal(Decimal::percent(15)), Decimal::zero());
    // Reference 1,000,000: up to 150,000 held (15%) is free.
    assert_eq!(fee(&c, 100_000, 0), 0);
    assert_eq!(fee(&c, 150_000, 0), 0);
    assert_eq!(fee(&c, 50_000, 100_000), 0);
}

#[test]
fn fee_rises_above_the_band_and_is_capped() {
    let c = curve();
    assert_eq!(c.marginal(Decimal::percent(20)), Decimal::permille(25));
    assert_eq!(c.marginal(Decimal::percent(25)), Decimal::percent(5));
    assert_eq!(c.marginal(Decimal::percent(90)), Decimal::percent(5));
    // Ramp from 150,000 to 250,000 held: the marginal fee goes from 0 to 5% linearly, so the
    // fee is 100,000 x 2.5% = 2,500.
    assert_eq!(fee(&c, 250_000, 0), 2_500);
    // Then 5% of everything above 250,000.
    assert_eq!(fee(&c, 400_000, 0), 2_500 + 7_500);
    // Fully in the capped part (300,000 held): exactly the cap.
    assert_eq!(fee(&c, 10_000, 300_000), 500);
}

#[test]
fn fee_is_measured_against_the_reference() {
    // The same entry is free against a reference twice as large (12.5% < 15%).
    let mut c = curve();
    c.reference = Uint128::new(2_000_000);
    assert_eq!(fee(&c, 250_000, 0), 0);
    // And the ramp scales with it: 300,000 to 500,000 held, 2.5% on average.
    assert_eq!(fee(&c, 500_000, 0), 5_000);
}

#[test]
fn fee_does_not_depend_on_how_an_entry_is_split() {
    let c = curve();
    // 100,000 -> 500,000 held: ramp 150,000-250,000 (2,500), then 250,000 at 5% (12,500).
    let whole = fee(&c, 400_000, 100_000);
    assert_eq!(whole, 15_000);
    let mut held = 100_000;
    let mut split = 0;
    for _ in 0..4 {
        split += fee(&c, 100_000, held);
        held += 100_000;
    }
    assert_eq!(split, whole);

    // Uneven parts: equal up to rounding (each part rounds up at most two pieces).
    let parts = [1u128, 33_333, 77_777, 12_345, 99_999, 176_545];
    assert_eq!(parts.iter().sum::<u128>(), 400_000);
    let mut held = 100_000;
    let mut split = 0;
    for part in parts {
        split += fee(&c, part, held);
        held += part;
    }
    assert!(
        split >= whole && split - whole <= 2 * parts.len() as u128,
        "{whole} vs {split}"
    );
}

#[test]
fn tiny_entries_use_the_marginal_fee() {
    let c = curve();
    // Already at 30% (marginal fee 5%): one unit pays a 5% fee, rounded up to 1.
    assert_eq!(fee(&c, 1, 300_000), 1);
    assert_eq!(fee(&c, 1_000, 300_000_000), 50);
    // On the ramp, at 20% (marginal 2.5%): 1,000 pays 25 and a fraction, rounded up.
    assert_eq!(fee(&c, 1_000, 200_000), 26);
}

#[test]
fn invalid_curves_are_refused() {
    let mut c = curve();
    c.target = Decimal::percent(99);
    assert!(c.validate().is_err());
    let mut c = curve();
    c.max_fee = Decimal::one();
    assert!(c.validate().is_err());
    let mut c = curve();
    c.reference = Uint128::zero();
    assert!(c.validate().is_err());
}

#[test]
fn quote_entry_ignores_the_pool_value() {
    let ctx = Ctx::new("1.25", Decimal::zero());
    // 200,000 hATOM at 1.25 = 250,000 into a vault holding none: 2,500 of fee, whatever the
    // pool value the vault passes.
    for pool_value in [500_000u128, 1_420_000, 100_000_000] {
        let quote: QuoteEntryResponse = ctx.port_query(PortInterfaceQueryMsg::QuoteEntry {
            amount: Uint128::new(200_000),
            held: Uint128::zero(),
            pool_value: Uint128::new(pool_value),
        });
        assert_eq!(quote.fee, Uint128::new(2_500));
        assert_eq!(quote.value, Uint128::new(247_500));
    }
}

// ========== QUERIES ==========

#[test]
fn instantiate_reads_denoms_from_hatom() {
    let ctx = Ctx::new("1.25", Decimal::zero());
    let rate: PortRateResponse = ctx.port_query(PortInterfaceQueryMsg::Rate {});
    assert_eq!(rate.base_denom, ATOM);
    assert_eq!(rate.rate, dec("1.25"));
    let config: crate::msg::ConfigResponse =
        ctx.standard_query(AdapterInterfaceQueryMsg::Config {});
    assert_eq!(config.config.hatom_denom, HATOM_DENOM);
    assert_eq!(config.config.hatom_contract, ctx.hatom);
}

#[test]
fn quote_entry_values_at_the_rate_less_the_fee() {
    let ctx = Ctx::new("1.25", Decimal::zero());
    let quote: QuoteEntryResponse = ctx.port_query(PortInterfaceQueryMsg::QuoteEntry {
        amount: Uint128::new(8_001),
        held: Uint128::zero(),
        pool_value: Uint128::new(1_000_000),
    });
    // 8,001 x 1.25 = 10,001.25, rounded down.
    assert_eq!(quote.value, Uint128::new(10_001));
    assert_eq!(quote.fee, Uint128::zero());
}

#[test]
fn quote_exit_from_holdings_and_with_a_mint() {
    let mut ctx = Ctx::new("1.25", Decimal::percent(1));
    ctx.hold(4_000);

    // Covered by the 4,000 held: 3,000 x 1.25 = 3,750.
    let quote: QuoteExitResponse = ctx.port_query(PortInterfaceQueryMsg::QuoteExit {
        value: Uint128::new(3_750),
        held: Uint128::new(4_000),
        pool_value: Uint128::new(1_000_000),
    });
    assert_eq!(quote.amount, Uint128::new(3_000));
    assert_eq!(quote.base_needed, Uint128::zero());

    // 30,000: 4,000 held (5,000) + 25,000 ATOM minting 19,800 (1% fee).
    let quote: QuoteExitResponse = ctx.port_query(PortInterfaceQueryMsg::QuoteExit {
        value: Uint128::new(30_000),
        held: Uint128::new(4_000),
        pool_value: Uint128::new(1_000_000),
    });
    assert_eq!(quote.amount, Uint128::new(23_800));
    assert_eq!(quote.base_needed, Uint128::new(25_000));

    let max: MaxExitResponse = ctx.port_query(PortInterfaceQueryMsg::MaxExit {
        base_available: Uint128::new(10_000),
        held: Uint128::new(4_000),
        pool_value: Uint128::new(1_000_000),
    });
    assert_eq!(max.value, Uint128::new(15_000));
    assert_eq!(max.amount, Uint128::new(4_000 + 7_920));
    assert_eq!(max.base_needed, Uint128::new(10_000));
}

#[test]
fn positions_are_hatom_only_and_for_the_vault() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    ctx.hold(4_000);
    let vault = ctx.vault.to_string();
    let other = ctx.deps.api.addr_make("other").to_string();

    let pos: DepositorPositionResponse =
        ctx.standard_query(AdapterInterfaceQueryMsg::DepositorPosition {
            depositor_address: vault.clone(),
            denom: HATOM_DENOM.to_string(),
        });
    assert_eq!(pos.amount, Uint128::new(4_000));
    for (depositor, denom) in [(vault.clone(), ATOM), (other, HATOM_DENOM)] {
        let pos: DepositorPositionResponse =
            ctx.standard_query(AdapterInterfaceQueryMsg::DepositorPosition {
                depositor_address: depositor,
                denom: denom.to_string(),
            });
        assert_eq!(pos.amount, Uint128::zero());
    }
    let available: AvailableAmountResponse =
        ctx.standard_query(AdapterInterfaceQueryMsg::AvailableForDeposit {
            depositor_address: vault,
            denom: ATOM.to_string(),
        });
    assert_eq!(available.amount, Uint128::zero());
}

// ========== EXECUTE ==========

#[test]
fn release_from_holdings() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    ctx.hold(4_000);
    let vault = ctx.vault.clone();
    let res = ctx.release(&vault, 3_000, &[]).unwrap();
    assert_eq!(res.messages.len(), 1);
    assert!(matches!(
        &res.messages[0].msg,
        CosmosMsg::Bank(BankMsg::Send { amount, .. }) if amount == &vec![Coin::new(3_000u128, HATOM_DENOM)]
    ));

    // ATOM attached when the holdings cover the release is refused.
    let err = ctx
        .release(&vault, 3_000, &[Coin::new(10u128, ATOM)])
        .unwrap_err();
    assert!(matches!(err, ContractError::UnexpectedFunds(_)));
}

#[test]
fn release_mints_the_shortfall_then_sends() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    ctx.hold(4_000);
    let vault = ctx.vault.clone();
    let res = ctx
        .release(&vault, 24_000, &[Coin::new(25_000u128, ATOM)])
        .unwrap();
    assert_eq!(res.messages.len(), 2);
    match &res.messages[0].msg {
        CosmosMsg::Wasm(WasmMsg::Execute {
            contract_addr,
            msg,
            funds,
        }) => {
            assert_eq!(contract_addr, ctx.hatom.as_str());
            assert_eq!(funds, &vec![Coin::new(25_000u128, ATOM)]);
            assert_eq!(
                from_json::<HTokenExecuteMsg>(msg).unwrap(),
                HTokenExecuteMsg::MintFromNative {
                    validator: None,
                    recipient: None,
                    max_legs: None,
                    min_out: Some(Uint128::new(20_000)),
                }
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        &res.messages[1].msg,
        CosmosMsg::Bank(BankMsg::Send { amount, .. }) if amount == &vec![Coin::new(24_000u128, HATOM_DENOM)]
    ));

    // No ATOM to mint with: refused.
    let err = ctx.release(&vault, 24_000, &[]).unwrap_err();
    assert!(matches!(err, ContractError::CannotRelease { .. }));
    // Another denom attached: refused.
    let err = ctx
        .release(&vault, 24_000, &[Coin::new(1u128, "uother")])
        .unwrap_err();
    assert!(matches!(err, ContractError::UnexpectedFunds(_)));
}

#[test]
fn only_the_vault_releases_and_deposits_only_hatom() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    ctx.hold(4_000);
    let stranger = ctx.deps.api.addr_make("stranger");
    let err = ctx.release(&stranger, 1, &[]).unwrap_err();
    assert!(matches!(err, ContractError::DepositorNotRegistered { .. }));

    let vault = ctx.vault.clone();
    let err = execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&vault, &[Coin::new(1u128, ATOM)]),
        ExecuteMsg::StandardAction(AdapterInterfaceMsg::Deposit {}),
    )
    .unwrap_err();
    assert!(matches!(err, ContractError::WrongDenom { .. }));
    execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&vault, &[Coin::new(1u128, HATOM_DENOM)]),
        ExecuteMsg::StandardAction(AdapterInterfaceMsg::Deposit {}),
    )
    .unwrap();
}

#[test]
fn a_single_depositor() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    let admin = ctx.admin.clone();
    let other = ctx.deps.api.addr_make("other");
    let err = execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&admin, &[]),
        ExecuteMsg::StandardAction(AdapterInterfaceMsg::RegisterDepositor {
            depositor_address: other.to_string(),
            metadata: None,
        }),
    )
    .unwrap_err();
    assert!(matches!(err, ContractError::SingleDepositor { .. }));
}

#[test]
fn unregister_only_a_registered_depositor() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    let admin = ctx.admin.clone();
    let other = ctx.deps.api.addr_make("other");
    let err = execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&admin, &[]),
        ExecuteMsg::StandardAction(AdapterInterfaceMsg::UnregisterDepositor {
            depositor_address: other.to_string(),
        }),
    )
    .unwrap_err();
    assert!(matches!(err, ContractError::DepositorNotRegistered { .. }));

    let vault = ctx.vault.clone();
    let res = execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&admin, &[]),
        ExecuteMsg::StandardAction(AdapterInterfaceMsg::UnregisterDepositor {
            depositor_address: vault.to_string(),
        }),
    )
    .unwrap();
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "action" && a.value == "unregister_depositor"));

    let err = execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&admin, &[]),
        ExecuteMsg::StandardAction(AdapterInterfaceMsg::UnregisterDepositor {
            depositor_address: vault.to_string(),
        }),
    )
    .unwrap_err();
    assert!(matches!(err, ContractError::DepositorNotRegistered { .. }));
}

#[test]
fn fee_curve_updates_are_admin_only() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    let mut new_curve = curve();
    new_curve.target = Decimal::percent(20);
    let vault = ctx.vault.clone();
    let err = execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&vault, &[]),
        ExecuteMsg::CustomAction(HatomPortAdapterMsg::UpdateFeeCurve {
            fee_curve: new_curve.clone(),
        }),
    )
    .unwrap_err();
    assert!(matches!(err, ContractError::UnauthorizedAdmin {}));
    let admin = ctx.admin.clone();
    execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&admin, &[]),
        ExecuteMsg::CustomAction(HatomPortAdapterMsg::UpdateFeeCurve {
            fee_curve: new_curve.clone(),
        }),
    )
    .unwrap();
    let config: crate::msg::ConfigResponse =
        ctx.standard_query(AdapterInterfaceQueryMsg::Config {});
    assert_eq!(config.config.fee_curve, new_curve);
}

#[test]
fn fee_recipient_updates_are_admin_only_and_carried_by_quotes() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    let quote: QuoteEntryResponse = ctx.port_query(PortInterfaceQueryMsg::QuoteEntry {
        amount: Uint128::new(1_000),
        held: Uint128::zero(),
        pool_value: Uint128::new(1_000_000),
    });
    assert_eq!(
        quote.fee_recipient,
        ctx.deps.api.addr_make("fee_recipient").to_string()
    );

    let treasury = ctx.deps.api.addr_make("treasury");
    let update = ExecuteMsg::CustomAction(HatomPortAdapterMsg::UpdateFeeRecipient {
        fee_recipient: treasury.to_string(),
    });
    let vault = ctx.vault.clone();
    let err = execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&vault, &[]),
        update.clone(),
    )
    .unwrap_err();
    assert!(matches!(err, ContractError::UnauthorizedAdmin {}));
    let admin = ctx.admin.clone();
    assert!(execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&admin, &[]),
        ExecuteMsg::CustomAction(HatomPortAdapterMsg::UpdateFeeRecipient {
            fee_recipient: "not an address".to_string(),
        }),
    )
    .is_err());
    execute(
        ctx.deps.as_mut(),
        mock_env(),
        message_info(&admin, &[]),
        update,
    )
    .unwrap();

    let config: crate::msg::ConfigResponse =
        ctx.standard_query(AdapterInterfaceQueryMsg::Config {});
    assert_eq!(config.config.fee_recipient, treasury);
    let quote: QuoteEntryResponse = ctx.port_query(PortInterfaceQueryMsg::QuoteEntry {
        amount: Uint128::new(1_000),
        held: Uint128::zero(),
        pool_value: Uint128::new(1_000_000),
    });
    assert_eq!(quote.fee_recipient, treasury.to_string());
}

// ========== OPERATOR AND REFERENCE ==========

fn env_at(seconds: u64) -> cosmwasm_std::Env {
    let mut env = mock_env();
    env.block.time = cosmwasm_std::Timestamp::from_seconds(seconds);
    env
}

const T0: u64 = 1_800_000_000;
const DAY: u64 = 86_400;

#[test]
fn instantiate_with_and_without_an_operator() {
    let ctx = Ctx::new("1.25", Decimal::zero());
    let config = ctx.config();
    assert_eq!(config.operator, None);
    assert_eq!(config.reference_limits, limits());
    assert_eq!(config.last_reference_update, None);

    let ctx = Ctx::with_operator("1.25", Decimal::zero(), Some("operator"));
    let config = ctx.config();
    assert_eq!(config.operator, Some(ctx.deps.api.addr_make("operator")));
    assert_eq!(config.reference_limits, limits());
    assert_eq!(config.last_reference_update, None);
}

#[test]
fn reference_limits_are_validated() {
    for max_step in [Decimal::zero(), Decimal::one(), Decimal::percent(150)] {
        let limits = ReferenceLimits {
            max_step,
            min_interval_seconds: DAY,
        };
        assert!(limits.validate().is_err(), "{max_step}");

        // At instantiate.
        let mut deps = mock_dependencies();
        let admin = deps.api.addr_make("admin");
        let hatom = deps.api.addr_make("hatom");
        let fee_recipient = deps.api.addr_make("fee_recipient");
        mock_hatom(&mut deps, hatom.clone(), dec("1.25"), Decimal::zero());
        let err = instantiate(
            deps.as_mut(),
            mock_env(),
            message_info(&admin, &[]),
            InstantiateMsg {
                admins: vec![admin.to_string()],
                depositor: None,
                hatom_contract: hatom.to_string(),
                fee_curve: curve(),
                fee_recipient: fee_recipient.to_string(),
                operator: None,
                reference_limits: limits,
            },
        )
        .unwrap_err();
        assert!(matches!(err, ContractError::Std(_)));
    }
    for max_step in [
        dec("0.000000000000000001"),
        dec("0.25"),
        dec("0.999999999999999999"),
    ] {
        ReferenceLimits {
            max_step,
            min_interval_seconds: 0,
        }
        .validate()
        .unwrap();
    }

    // On update.
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    let admin = ctx.admin.clone();
    let err = ctx
        .custom(
            &admin,
            &mock_env(),
            HatomPortAdapterMsg::UpdateReferenceLimits {
                reference_limits: ReferenceLimits {
                    max_step: Decimal::one(),
                    min_interval_seconds: DAY,
                },
            },
        )
        .unwrap_err();
    assert!(matches!(err, ContractError::Std(_)));
    assert_eq!(ctx.config().reference_limits, limits());
}

#[test]
fn reference_limits_updates_are_admin_only() {
    let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), Some("operator"));
    let new_limits = ReferenceLimits {
        max_step: Decimal::percent(10),
        min_interval_seconds: 3_600,
    };
    let msg = HatomPortAdapterMsg::UpdateReferenceLimits {
        reference_limits: new_limits.clone(),
    };
    let operator = ctx.deps.api.addr_make("operator");
    let err = ctx.custom(&operator, &mock_env(), msg.clone()).unwrap_err();
    assert!(matches!(err, ContractError::UnauthorizedAdmin {}));
    let admin = ctx.admin.clone();
    let res = ctx.custom(&admin, &mock_env(), msg).unwrap();
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "action" && a.value == "update_reference_limits"));
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "max_step" && a.value == "0.1"));
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "min_interval_seconds" && a.value == "3600"));
    assert_eq!(ctx.config().reference_limits, new_limits);
}

#[test]
fn operator_updates_are_admin_only() {
    let mut ctx = Ctx::new("1.25", Decimal::zero());
    let operator = ctx.deps.api.addr_make("operator");
    let msg = HatomPortAdapterMsg::UpdateOperator {
        operator: Some(operator.to_string()),
    };
    let err = ctx.custom(&operator, &mock_env(), msg.clone()).unwrap_err();
    assert!(matches!(err, ContractError::UnauthorizedAdmin {}));

    let admin = ctx.admin.clone();
    let err = ctx
        .custom(
            &admin,
            &mock_env(),
            HatomPortAdapterMsg::UpdateOperator {
                operator: Some("not an address".to_string()),
            },
        )
        .unwrap_err();
    assert!(matches!(err, ContractError::Std(_)));

    let res = ctx.custom(&admin, &mock_env(), msg).unwrap();
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "action" && a.value == "update_operator"));
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "operator" && a.value == operator.as_str()));
    assert_eq!(ctx.config().operator, Some(operator));

    let res = ctx
        .custom(
            &admin,
            &mock_env(),
            HatomPortAdapterMsg::UpdateOperator { operator: None },
        )
        .unwrap();
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "operator" && a.value == "none"));
    assert_eq!(ctx.config().operator, None);
}

#[test]
fn only_the_operator_updates_the_reference() {
    let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), Some("operator"));
    let admin = ctx.admin.clone();
    let vault = ctx.vault.clone();
    let stranger = ctx.deps.api.addr_make("stranger");
    for sender in [&admin, &vault, &stranger] {
        let err = ctx
            .update_reference(sender, &env_at(T0), 1_100_000)
            .unwrap_err();
        assert!(matches!(err, ContractError::UnauthorizedOperator {}));
    }
    assert_eq!(ctx.config().fee_curve, curve());

    // The first update has no wait, and changes only `reference`.
    let operator = ctx.deps.api.addr_make("operator");
    let res = ctx
        .update_reference(&operator, &env_at(T0), 1_100_000)
        .unwrap();
    for (key, value) in [
        ("action", "update_reference"),
        ("sender", operator.as_str()),
        ("previous_reference", "1000000"),
        ("reference", "1100000"),
        ("updated_at", &T0.to_string()),
    ] {
        assert!(
            res.attributes
                .iter()
                .any(|a| a.key == key && a.value == value),
            "{key}"
        );
    }
    let config = ctx.config();
    let mut expected = curve();
    expected.reference = Uint128::new(1_100_000);
    assert_eq!(config.fee_curve, expected);
    assert_eq!(
        config.last_reference_update,
        Some(cosmwasm_std::Timestamp::from_seconds(T0))
    );

    // The quotes use it: 250,000 entering is now on the ramp from 165,000 (2,500 before).
    let quote: QuoteEntryResponse = ctx.port_query(PortInterfaceQueryMsg::QuoteEntry {
        amount: Uint128::new(200_000),
        held: Uint128::zero(),
        pool_value: Uint128::zero(),
    });
    assert_eq!(
        quote.fee,
        expected
            .entry_fee(Uint128::new(250_000), Uint128::zero())
            .unwrap()
    );
    assert!(quote.fee < Uint128::new(2_500));
}

#[test]
fn reference_step_bounds_up_and_down() {
    let operator_name = Some("operator");
    // 1,000,000 with a 25% step: 750,000 to 1,250,000, inclusive.
    for (reference, allowed) in [
        (1_250_000u128, true),
        (1_250_001, false),
        (750_000, true),
        (749_999, false),
        (1_000_000, true),
        (0, false),
    ] {
        let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), operator_name);
        let operator = ctx.deps.api.addr_make("operator");
        let result = ctx.update_reference(&operator, &env_at(T0), reference);
        if allowed {
            result.unwrap();
            assert_eq!(ctx.config().fee_curve.reference, Uint128::new(reference));
        } else {
            let err = result.unwrap_err();
            if reference == 0 {
                assert!(matches!(err, ContractError::Std(_)));
            } else {
                assert!(
                    matches!(err, ContractError::ReferenceStepTooLarge { .. }),
                    "{reference}: {err:?}"
                );
            }
            assert_eq!(ctx.config().fee_curve, curve());
            assert_eq!(ctx.config().last_reference_update, None);
        }
    }

    // Bounds that are not whole units: from 1,000,001 (set by the admins), 25% gives
    // 750,000.75 to 1,250,001.25, so 750,001 to 1,250,001.
    for (reference, allowed) in [
        (750_000u128, false),
        (750_001, true),
        (1_250_001, true),
        (1_250_002, false),
    ] {
        let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), operator_name);
        let admin = ctx.admin.clone();
        ctx.custom(
            &admin,
            &mock_env(),
            HatomPortAdapterMsg::UpdateFeeCurve {
                fee_curve: FeeCurve {
                    reference: Uint128::new(1_000_001),
                    ..curve()
                },
            },
        )
        .unwrap();
        let operator = ctx.deps.api.addr_make("operator");
        let result = ctx.update_reference(&operator, &env_at(T0), reference);
        assert_eq!(result.is_ok(), allowed, "{reference}");
    }
}

#[test]
fn the_step_is_measured_from_the_current_reference() {
    let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), Some("operator"));
    let operator = ctx.deps.api.addr_make("operator");
    ctx.update_reference(&operator, &env_at(T0), 1_250_000)
        .unwrap();
    // From 1,250,000: up to 1,562,500.
    let err = ctx
        .update_reference(&operator, &env_at(T0 + DAY), 1_562_501)
        .unwrap_err();
    assert!(matches!(err, ContractError::ReferenceStepTooLarge { .. }));
    ctx.update_reference(&operator, &env_at(T0 + DAY), 1_562_500)
        .unwrap();

    // An admin change of `reference` moves the base of the next step.
    let admin = ctx.admin.clone();
    ctx.custom(
        &admin,
        &env_at(T0 + DAY + 1),
        HatomPortAdapterMsg::UpdateFeeCurve {
            fee_curve: FeeCurve {
                reference: Uint128::new(4_000_000),
                ..curve()
            },
        },
    )
    .unwrap();
    let err = ctx
        .update_reference(&operator, &env_at(T0 + 2 * DAY), 1_562_500)
        .unwrap_err();
    assert!(matches!(err, ContractError::ReferenceStepTooLarge { .. }));
    ctx.update_reference(&operator, &env_at(T0 + 2 * DAY), 3_000_000)
        .unwrap();
}

#[test]
fn reference_updates_wait_the_minimum_interval() {
    let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), Some("operator"));
    let operator = ctx.deps.api.addr_make("operator");
    ctx.update_reference(&operator, &env_at(T0), 1_100_000)
        .unwrap();

    for at in [T0, T0 + 1, T0 + DAY - 1] {
        let err = ctx
            .update_reference(&operator, &env_at(at), 1_200_000)
            .unwrap_err();
        assert_eq!(
            err,
            ContractError::ReferenceUpdateTooSoon {
                next_allowed: T0 + DAY
            }
        );
    }
    assert_eq!(ctx.config().fee_curve.reference, Uint128::new(1_100_000));

    // Exactly at the end of the interval.
    ctx.update_reference(&operator, &env_at(T0 + DAY), 1_200_000)
        .unwrap();
    // And after it.
    ctx.update_reference(&operator, &env_at(T0 + 3 * DAY + 5), 1_300_000)
        .unwrap();
    assert_eq!(
        ctx.config().last_reference_update,
        Some(cosmwasm_std::Timestamp::from_seconds(T0 + 3 * DAY + 5))
    );
}

#[test]
fn admin_fee_curve_updates_bypass_the_limits_and_keep_the_clock() {
    let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), Some("operator"));
    let operator = ctx.deps.api.addr_make("operator");
    ctx.update_reference(&operator, &env_at(T0), 1_100_000)
        .unwrap();

    // Within the operator's interval, and ten times the reference: the admin may.
    let admin = ctx.admin.clone();
    let new_curve = FeeCurve {
        reference: Uint128::new(11_000_000),
        ..curve()
    };
    ctx.custom(
        &admin,
        &env_at(T0 + 1),
        HatomPortAdapterMsg::UpdateFeeCurve {
            fee_curve: new_curve.clone(),
        },
    )
    .unwrap();
    let config = ctx.config();
    assert_eq!(config.fee_curve, new_curve);
    assert_eq!(
        config.last_reference_update,
        Some(cosmwasm_std::Timestamp::from_seconds(T0))
    );

    // The operator still waits for the interval from its own last update.
    let err = ctx
        .update_reference(&operator, &env_at(T0 + DAY - 1), 12_000_000)
        .unwrap_err();
    assert!(matches!(err, ContractError::ReferenceUpdateTooSoon { .. }));
    ctx.update_reference(&operator, &env_at(T0 + DAY), 12_000_000)
        .unwrap();
}

#[test]
fn a_replaced_operator_keeps_the_clock_and_a_cleared_one_is_refused() {
    let mut ctx = Ctx::with_operator("1.25", Decimal::zero(), Some("operator"));
    let operator = ctx.deps.api.addr_make("operator");
    ctx.update_reference(&operator, &env_at(T0), 1_100_000)
        .unwrap();

    let admin = ctx.admin.clone();
    let next = ctx.deps.api.addr_make("next_operator");
    ctx.custom(
        &admin,
        &env_at(T0 + 10),
        HatomPortAdapterMsg::UpdateOperator {
            operator: Some(next.to_string()),
        },
    )
    .unwrap();
    assert_eq!(
        ctx.config().last_reference_update,
        Some(cosmwasm_std::Timestamp::from_seconds(T0))
    );

    // The previous operator is refused; the new one waits for the same interval.
    let err = ctx
        .update_reference(&operator, &env_at(T0 + DAY), 1_200_000)
        .unwrap_err();
    assert!(matches!(err, ContractError::UnauthorizedOperator {}));
    let err = ctx
        .update_reference(&next, &env_at(T0 + DAY - 1), 1_200_000)
        .unwrap_err();
    assert!(matches!(err, ContractError::ReferenceUpdateTooSoon { .. }));
    ctx.update_reference(&next, &env_at(T0 + DAY), 1_200_000)
        .unwrap();

    // Cleared: nobody updates `reference` but the admins.
    ctx.custom(
        &admin,
        &env_at(T0 + 2 * DAY),
        HatomPortAdapterMsg::UpdateOperator { operator: None },
    )
    .unwrap();
    for sender in [&operator, &next] {
        let err = ctx
            .update_reference(sender, &env_at(T0 + 5 * DAY), 1_300_000)
            .unwrap_err();
        assert!(matches!(err, ContractError::UnauthorizedOperator {}));
    }
    assert_eq!(ctx.config().fee_curve.reference, Uint128::new(1_200_000));
}
