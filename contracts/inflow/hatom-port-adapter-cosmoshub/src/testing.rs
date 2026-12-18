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
    fee::FeeCurve,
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
        target: Decimal::percent(10),
        band: Decimal::percent(5),
        slope: Decimal::percent(50),
        max_fee: Decimal::percent(5),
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
        let mut deps = mock_dependencies();
        let admin = deps.api.addr_make("admin");
        let vault = deps.api.addr_make("vault");
        let hatom = deps.api.addr_make("hatom");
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

#[test]
fn fee_is_zero_within_the_band() {
    let c = curve();
    assert_eq!(c.marginal(Decimal::percent(15)), Decimal::zero());
    // 10,000 into a 100,000 pool holding 0: share after 10,000 / 110,000 < 15%.
    assert_eq!(
        c.entry_fee(Uint128::new(10_000), Uint128::zero(), Uint128::new(100_000))
            .unwrap(),
        Uint128::zero()
    );
}

#[test]
fn fee_rises_above_the_band_and_is_capped() {
    let c = curve();
    assert_eq!(c.marginal(Decimal::percent(20)), Decimal::permille(25));
    assert_eq!(c.marginal(Decimal::percent(25)), Decimal::percent(5));
    assert_eq!(c.marginal(Decimal::percent(90)), Decimal::percent(5));
    // Fully in the capped part (share 30% -> ~31%): exactly the cap.
    assert_eq!(
        c.entry_fee(
            Uint128::new(10_000),
            Uint128::new(300_000),
            Uint128::new(1_000_000)
        )
        .unwrap(),
        Uint128::new(500)
    );
}

#[test]
fn fee_does_not_depend_on_how_an_entry_is_split() {
    let c = curve();
    let pool = Uint128::new(1_000_000);
    let whole = c
        .entry_fee(Uint128::new(400_000), Uint128::new(100_000), pool)
        .unwrap();
    let mut held = Uint128::new(100_000);
    let mut pool_now = pool;
    let mut split = Uint128::zero();
    for _ in 0..4 {
        let part = Uint128::new(100_000);
        split += c.entry_fee(part, held, pool_now).unwrap();
        held += part;
        pool_now += part;
    }
    // Equal up to rounding (one unit per part) and the quadrature's error.
    let diff = whole.abs_diff(split);
    assert!(diff <= Uint128::new(4), "{whole} vs {split}");
}

#[test]
fn tiny_entries_use_the_marginal_fee() {
    let c = curve();
    // Already at 30% (marginal fee 5%): one unit pays a 5% fee, rounded up to 1.
    let fee = c
        .entry_fee(
            Uint128::new(1),
            Uint128::new(300_000),
            Uint128::new(1_000_000),
        )
        .unwrap();
    assert_eq!(fee, Uint128::one());
    let fee = c
        .entry_fee(
            Uint128::new(1_000),
            Uint128::new(300_000_000),
            Uint128::new(1_000_000_000),
        )
        .unwrap();
    assert_eq!(fee, Uint128::new(50));
}

#[test]
fn invalid_curves_are_refused() {
    let mut c = curve();
    c.target = Decimal::percent(99);
    assert!(c.validate().is_err());
    let mut c = curve();
    c.max_fee = Decimal::one();
    assert!(c.validate().is_err());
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
