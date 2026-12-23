//! Integration tests in cw-multi-test, on the harness in `multitest`.

use cosmwasm_std::{Addr, Coin, Decimal, Uint128};
use cw_multi_test::{error::AnyResult, AppResponse, BankSudo, ContractWrapper, Executor};
use interface::{
    inflow_adapter::AdapterInterfaceMsg,
    inflow_vault::{
        AllocationMode, Config as VaultConfig, ConfigResponse as VaultConfigResponse,
        DeploymentTracking, DryRunDepositInDenomResponse, DryRunWithdrawInDenomResponse,
        ExecuteMsg, MaxWithdrawInDenomResponse, PortHoldingsResponse, QueryMsg,
    },
};

use crate::{error::ContractError, multitest::*};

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
        .execute(
            &user,
            ExecuteMsg::Withdraw { on_behalf_of: None },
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
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, HATOM)],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortEntryDisabled { .. }
    ));

    let shares = suite.shares_denom.clone();
    let err = suite
        .execute(
            &user,
            ExecuteMsg::WithdrawInDenom {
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
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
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
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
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
        .execute(
            &lock,
            ExecuteMsg::Deposit { on_behalf_of: None },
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
    suite.enable_port(Some(&suite.user.clone()), 5_000_000);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let shares_denom = suite.shares_denom.clone();

    let dry: DryRunDepositInDenomResponse = suite
        .query(QueryMsg::DryRunDepositInDenom {
            denom: HATOM.to_string(),
            amount: Uint128::new(40_000),
        })
        .unwrap();
    assert_eq!(dry.value.u128(), 50_000);
    assert_eq!(dry.fee.u128(), 0);

    let shares_before = suite.balance(&user, &shares_denom);
    suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(40_000u128, HATOM)],
        )
        .unwrap();
    let minted = suite.balance(&user, &shares_denom) - shares_before;
    assert_eq!(minted, dry.shares.u128());

    // Exit 20,000 shares (20,000 ATOM of value) in hATOM: 16,000 hATOM from the port's holdings,
    // no ATOM sent along.
    let quote: DryRunWithdrawInDenomResponse = suite
        .query(QueryMsg::DryRunWithdrawInDenom {
            denom: HATOM.to_string(),
            shares: Uint128::new(20_000),
        })
        .unwrap();
    assert_eq!(quote.amount.u128(), 16_000);
    assert_eq!(quote.base_needed.u128(), 0);

    let hatom_before = suite.balance(&user, HATOM);
    let vault_atom_before = suite.balance(&suite.vault.clone(), ATOM);
    suite
        .execute(
            &user,
            ExecuteMsg::WithdrawInDenom {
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
    suite.enable_port(Some(&suite.user.clone()), 5_000_000);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let shares_denom = suite.shares_denom.clone();

    // The port holds 4,000 hATOM (5,000 ATOM).
    suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(4_000u128, HATOM)],
        )
        .unwrap();

    // Exit 30,000 ATOM of value: 4,000 hATOM held (5,000) + 25,000 ATOM sent to mint
    // 25,000 / 1.25 x 0.99 = 19,800 hATOM.
    let quote: DryRunWithdrawInDenomResponse = suite
        .query(QueryMsg::DryRunWithdrawInDenom {
            denom: HATOM.to_string(),
            shares: Uint128::new(30_000),
        })
        .unwrap();
    assert_eq!(quote.base_needed.u128(), 25_000);
    assert_eq!(quote.amount.u128(), 23_800);

    let hatom_before = suite.balance(&user, HATOM);
    let vault_atom_before = suite.balance(&suite.vault.clone(), ATOM);
    suite
        .execute(
            &user,
            ExecuteMsg::WithdrawInDenom {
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
    suite.enable_port(Some(&suite.user.clone()), 5_000_000);
    suite.deposit_atom(100_000);
    let admin = suite.admin.clone();
    let user = suite.user.clone();
    let shares_denom = suite.shares_denom.clone();

    // Deploy 90,000 ATOM: 10,000 liquid left.
    suite
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(90_000),
            },
            &[],
        )
        .unwrap();

    let max: MaxWithdrawInDenomResponse = suite
        .query(QueryMsg::MaxWithdrawInDenom {
            denom: HATOM.to_string(),
        })
        .unwrap();
    assert_eq!(max.value.u128(), 10_000);
    assert_eq!(max.amount.u128(), 8_000);
    assert_eq!(max.shares.u128(), 10_000);

    let err = suite
        .execute(
            &user,
            ExecuteMsg::WithdrawInDenom {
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
        .execute(
            &user,
            ExecuteMsg::WithdrawInDenom {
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
    suite.enable_port(Some(&suite.user.clone()), 10_000);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let admin = suite.admin.clone();

    suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(10_000u128, HATOM)],
        )
        .unwrap();
    let err = suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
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
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(10_000),
            },
            &[],
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositFromDeployment {},
            &[Coin::new(5_000u128, HATOM)],
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositToAdapterInDenom {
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
fn deposit_in_denom_cap_at_the_exact_boundary() {
    let mut suite = Suite::new(Decimal::one(), Decimal::zero());
    suite.register_port(None);
    suite.enable_port(Some(&suite.user.clone()), 5_000_000);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let admin = suite.admin.clone();
    let control_center = suite.control_center.clone();
    suite
        .app
        .execute_contract(
            admin,
            control_center,
            &interface::inflow_control_center::ExecuteMsg::UpdateConfig {
                config: interface::inflow_control_center::UpdateConfigData {
                    deposit_cap: Some(Uint128::new(1_010_000)),
                },
            },
            &[],
        )
        .unwrap();

    let deposit = |suite: &mut Suite, amount: u128| {
        suite.execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(amount, HATOM)],
        )
    };

    // At rate 1, the pool value with the deposit included is 1,000,000 + amount.
    let err = deposit(&mut suite, 10_001).unwrap_err();
    assert!(
        contract_error(err)
            .to_string()
            .contains("deposit cap has been reached"),
        "one unit above the cap"
    );

    // Exactly at the cap: accepted.
    deposit(&mut suite, 10_000).unwrap();
    assert_eq!(suite.pool().total_pool_value.u128(), 1_010_000);

    // Any further unit is above it.
    let err = deposit(&mut suite, 1).unwrap_err();
    assert!(contract_error(err)
        .to_string()
        .contains("deposit cap has been reached"));
}

#[test]
fn entry_fee_above_the_band() {
    let mut suite = Suite::new(Decimal::one(), Decimal::zero());
    suite.register_port(None);
    suite.enable_port(Some(&suite.user.clone()), 5_000_000);
    suite.deposit_atom(100_000);
    suite.set_fee_reference(100_000);

    // The hATOM held goes from 0 to 50,000, i.e. 0 to 50% of the 100,000 reference. The
    // marginal fee is 0 up to 15%, then 0.5 x (s - 15%) up to the 5% cap at 25%: 0 on the first
    // 15,000, 2.5% on average on the next 10,000 (250), 5% on the last 25,000 (1,250).
    let dry: DryRunDepositInDenomResponse = suite
        .query(QueryMsg::DryRunDepositInDenom {
            denom: HATOM.to_string(),
            amount: Uint128::new(50_000),
        })
        .unwrap();
    assert_eq!(dry.fee.u128(), 1_500);
    assert_eq!(dry.value.u128(), 48_500);
    // The entrant's shares are priced on the net value; the fee recipient gets shares for the
    // fee, at the same price.
    assert_eq!(dry.shares.u128(), 48_500);

    let user = suite.user.clone();
    suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(50_000u128, HATOM)],
        )
        .unwrap();
    let pool = suite.pool();
    assert_eq!(pool.total_pool_value.u128(), 150_000);
    assert_eq!(pool.total_shares_issued.u128(), 150_000);
    assert_eq!(
        suite.balance(&suite.fee_recipient.clone(), &suite.shares_denom.clone()),
        1_500
    );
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
        .query(QueryMsg::PortHoldings {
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
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(10_000),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.deployed_amount(), 10_000);

    // It comes back in hATOM: the deployed amount drops by its value, it lands in the vault.
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositFromDeployment {},
            &[Coin::new(8_000u128, HATOM)],
        )
        .unwrap();
    assert_eq!(suite.deployed_amount(), 0);
    assert_eq!(suite.balance(&suite.vault.clone(), HATOM), 8_000);
    // 90,000 ATOM + 10,000 of hATOM.
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);

    // Into the Tracked venue: deployed amount + 2,500.
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositToAdapterInDenom {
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
        .execute(
            &admin,
            ExecuteMsg::MoveAdapterFunds {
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
        .execute(
            &admin,
            ExecuteMsg::WithdrawFromAdapterInDenom {
                adapter_name: PORT_ADAPTER.to_string(),
                denom: HATOM.to_string(),
                amount: Uint128::new(2_000),
            },
            &[],
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeploymentInDenom {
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
        .execute(
            &admin,
            ExecuteMsg::MoveAdapterFunds {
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
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeploymentInDenom {
                denom: HATOM.to_string(),
                amount: Uint128::new(1),
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(contract_error(err), ContractError::NoPort { .. }));
}

/// The port's last good rate, as the vault stored it.
fn stored_rate(suite: &Suite) -> Option<Decimal> {
    suite
        .app
        .wrap()
        .query_wasm_raw(
            &suite.vault,
            crate::state::PORT_RATES.key(HATOM.to_string()).to_vec(),
        )
        .unwrap()
        .map(|raw| cosmwasm_std::from_json(raw).unwrap())
}

/// 500,000 ATOM from `user` (shares 1:1), then 100,000 hATOM entered by `user` at 1.25
/// (125,000, inside the free band): pool 625,000, 625,000 shares; the port holds the hATOM.
fn suite_holding_hatom() -> Suite {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(500_000);
    suite.register_port(None);
    let user = suite.user.clone();
    suite.enable_port(Some(&user), 5_000_000);
    suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(100_000u128, HATOM)],
        )
        .unwrap();
    assert_eq!(suite.pool().total_pool_value.u128(), 625_000);
    suite
}

#[test]
fn register_port_stores_the_first_rate() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    assert_eq!(stored_rate(&suite), None);
    suite.register_port(None);
    assert_eq!(stored_rate(&suite), Some(dec("1.25")));
}

#[test]
fn a_failing_port_rate_values_the_port_at_its_last_good_rate() {
    let mut suite = suite_holding_hatom();
    let user = suite.user.clone();
    let admin = suite.admin.clone();
    let shares_denom = suite.shares_denom.clone();

    // The rate rises to 1.30 and an ATOM deposit stores it.
    suite.set_rate(dec("1.3"));
    suite.deposit_atom(1_000);
    assert_eq!(stored_rate(&suite), Some(dec("1.3")));

    // hATOM's rate starts failing (stand-in: rate 0, which the port adapter refuses).
    suite.set_rate(Decimal::zero());

    // The pool is valued at the stored rate: 501,000 ATOM + 100,000 x 1.30.
    let pool = suite.pool();
    assert_eq!(pool.total_pool_value.u128(), 631_000);

    // ATOM deposit: works, priced on that pool value.
    let supply = pool.total_shares_issued.u128();
    let before = suite.balance(&user, &shares_denom);
    suite.deposit_atom(10_000);
    let minted = suite.balance(&user, &shares_denom) - before;
    assert_eq!(minted, 10_000 * supply / 631_000);
    assert_eq!(suite.pool().total_pool_value.u128(), 641_000);

    // ATOM withdrawal: works, paid at the same share price.
    let pool = suite.pool();
    let atom_before = suite.balance(&user, ATOM);
    suite
        .execute(
            &user,
            ExecuteMsg::Withdraw { on_behalf_of: None },
            &[Coin::new(10_000u128, shares_denom.as_str())],
        )
        .unwrap();
    assert_eq!(
        suite.balance(&user, ATOM) - atom_before,
        10_000 * pool.total_pool_value.u128() / pool.total_shares_issued.u128()
    );

    // A queued ATOM withdrawal and its cancellation: work. The liquid ATOM is deployed first.
    let liquid = suite.balance(&suite.vault.clone(), ATOM);
    suite
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(liquid),
            },
            &[],
        )
        .unwrap();
    let res = suite
        .execute(
            &user,
            ExecuteMsg::Withdraw { on_behalf_of: None },
            &[Coin::new(5_000u128, shares_denom.as_str())],
        )
        .unwrap();
    let id: u64 = res
        .events
        .iter()
        .flat_map(|e| e.attributes.iter())
        .find(|a| a.key == "withdrawal_id")
        .unwrap()
        .value
        .parse()
        .unwrap();
    suite
        .execute(
            &user,
            ExecuteMsg::CancelWithdrawal {
                withdrawal_ids: vec![id],
            },
            &[],
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositFromDeployment {},
            &[Coin::new(liquid, ATOM)],
        )
        .unwrap();

    // hATOM entries and exits: refused.
    assert!(suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, HATOM)],
        )
        .is_err());
    let err = suite
        .execute(
            &user,
            ExecuteMsg::WithdrawInDenom {
                denom: HATOM.to_string(),
                on_behalf_of: None,
            },
            &[Coin::new(1_000u128, shares_denom.as_str())],
        )
        .unwrap_err();
    assert!(format!("{err:#}").contains("rate is zero"), "{err:#}");

    // Deployment in hATOM out of the vault: refused (it is valued at the live rate). Pulling the
    // hATOM from the port to the vault needs no rate, and the pool value doesn't move.
    suite
        .execute(
            &admin,
            ExecuteMsg::WithdrawFromAdapterInDenom {
                adapter_name: PORT_ADAPTER.to_string(),
                denom: HATOM.to_string(),
                amount: Uint128::new(10_000),
            },
            &[],
        )
        .unwrap();
    let value = suite.pool().total_pool_value.u128();
    assert!(suite
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeploymentInDenom {
                denom: HATOM.to_string(),
                amount: Uint128::new(10_000),
            },
            &[],
        )
        .is_err());
    assert_eq!(stored_rate(&suite), Some(dec("1.3")));

    // The rate answers again: the next ATOM deposit stores it, and hATOM moves again.
    suite.set_rate(dec("1.35"));
    suite.deposit_atom(1_000);
    assert_eq!(stored_rate(&suite), Some(dec("1.35")));
    assert_eq!(
        suite.pool().total_pool_value.u128(),
        value + 1_000 + 100_000 * 5 / 100
    );
    suite
        .execute(
            &user,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, HATOM)],
        )
        .unwrap();
    suite
        .execute(
            &user,
            ExecuteMsg::WithdrawInDenom {
                denom: HATOM.to_string(),
                on_behalf_of: None,
            },
            &[Coin::new(1_000u128, shares_denom.as_str())],
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeploymentInDenom {
                denom: HATOM.to_string(),
                amount: Uint128::new(10_000),
            },
            &[],
        )
        .unwrap();
}

#[test]
fn a_port_holding_nothing_reads_no_rate() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.deposit_atom(100_000);
    suite.set_rate(Decimal::zero());
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);
    suite.deposit_atom(1_000);
    assert_eq!(stored_rate(&suite), Some(dec("1.25")));
}

#[test]
fn the_port_is_valued_from_its_bank_balance_not_its_position_answer() {
    let mut suite = suite_holding_hatom();
    let admin = suite.admin.clone();
    let port = suite.port.clone();
    let vault = suite.vault.clone();
    // The port adapter stops answering a position for the vault: the valuation reads the
    // port adapter's balance itself, so nothing moves and the ATOM paths keep working.
    suite
        .app
        .execute_contract(
            admin,
            port,
            &hatom_port_adapter_cosmoshub::msg::ExecuteMsg::StandardAction(
                AdapterInterfaceMsg::UnregisterDepositor {
                    depositor_address: vault.to_string(),
                },
            ),
            &[],
        )
        .unwrap();
    assert_eq!(suite.pool().total_pool_value.u128(), 625_000);
    let holdings: PortHoldingsResponse = suite
        .query(QueryMsg::PortHoldings {
            denom: HATOM.to_string(),
        })
        .unwrap();
    assert_eq!(holdings.in_port.u128(), 100_000);
    suite.deposit_atom(1_000);
    assert_eq!(suite.pool().total_pool_value.u128(), 626_000);
}

#[test]
fn port_adapter_stays_manual_not_tracked_and_registered() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    let admin = suite.admin.clone();

    for msg in [
        ExecuteMsg::UnregisterAdapter {
            name: PORT_ADAPTER.to_string(),
        },
        ExecuteMsg::SetAdapterAllocationMode {
            name: PORT_ADAPTER.to_string(),
            allocation_mode: AllocationMode::Automated,
        },
        ExecuteMsg::SetAdapterDeploymentTracking {
            name: PORT_ADAPTER.to_string(),
            deployment_tracking: DeploymentTracking::Tracked,
        },
    ] {
        let err = suite.execute(&admin, msg, &[]).unwrap_err();
        assert!(matches!(
            contract_error(err),
            ContractError::AdapterUsedByPort { .. }
        ));
    }

    let err = suite
        .execute(
            &admin,
            ExecuteMsg::SwapDepositDenom {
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
        .execute(
            &admin,
            ExecuteMsg::RegisterPort {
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
        .execute(
            &admin,
            ExecuteMsg::UnregisterPort {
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
        .execute(
            &user,
            ExecuteMsg::RegisterPort {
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
fn entry_is_enabled_only_with_an_allowed_depositor() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    let admin = suite.admin.clone();
    let lock = suite.lock.clone();
    let update = |allowed: Option<&Addr>, entry_enabled: bool| ExecuteMsg::UpdatePort {
        denom: HATOM.to_string(),
        max: Uint128::new(5_000_000),
        allowed_depositor: allowed.map(|a| a.to_string()),
        entry_enabled,
        exit_enabled: true,
    };

    let err = suite.execute(&admin, update(None, true), &[]).unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortEntryWithoutDepositor { denom } if denom == HATOM
    ));

    // Exits alone need no depositor.
    suite.execute(&admin, update(None, false), &[]).unwrap();
    suite
        .execute(&admin, update(Some(&lock), true), &[])
        .unwrap();

    // Clearing the depositor while entry is enabled is refused too.
    let err = suite.execute(&admin, update(None, true), &[]).unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::PortEntryWithoutDepositor { .. }
    ));
    let port: interface::inflow_vault::PortInfo = suite
        .query(QueryMsg::Port {
            denom: HATOM.to_string(),
        })
        .unwrap();
    assert_eq!(port.allowed_depositor, Some(lock));
    assert!(port.entry_enabled);
}

#[test]
fn release_surplus_stays_in_the_port_and_counts_in_the_vault_position() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.deposit_atom(1_000_000);
    let user = suite.user.clone();
    let vault = suite.vault.clone();
    let port = suite.port.clone();
    let user_hatom_before = suite.balance(&user, HATOM);

    // The vault releases 8,000 hATOM it does not hold, sending 12,500 ATOM: hATOM mints
    // 12,500 / 1.25 = 10,000 (min_out 8,000), 8,000 go to the user, 2,000 stay in the adapter.
    suite
        .app
        .execute_contract(
            vault.clone(),
            port.clone(),
            &hatom_port_adapter_cosmoshub::msg::ExecuteMsg::PortAction(
                interface::inflow_port::PortInterfaceMsg::Release {
                    amount: Uint128::new(8_000),
                    recipient: user.to_string(),
                },
            ),
            &[Coin::new(12_500u128, ATOM)],
        )
        .unwrap();
    assert_eq!(suite.balance(&user, HATOM), user_hatom_before + 8_000);
    assert_eq!(suite.balance(&port, HATOM), 2_000);
    assert_eq!(suite.balance(&port, ATOM), 0);

    let holdings: PortHoldingsResponse = suite
        .query(QueryMsg::PortHoldings {
            denom: HATOM.to_string(),
        })
        .unwrap();
    assert_eq!(holdings.in_port.u128(), 2_000);
    assert_eq!(holdings.in_adapters.u128(), 2_000);
    assert_eq!(holdings.in_vault.u128(), 0);
    assert_eq!(holdings.value.u128(), 2_500);
    // 1,000,000 - 12,500 ATOM + 2,000 hATOM at 1.25.
    assert_eq!(suite.pool().total_pool_value.u128(), 990_000);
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
        .query_wasm_smart::<VaultConfigResponse>(&suite.vault, &QueryMsg::Config {})
        .unwrap()
        .config;
    assert_eq!(config.deposit_denom, ATOM);
    assert_eq!(
        config.vault_shares_denom,
        format!("factory/{}/{SUBDENOM}", suite.vault)
    );
}

// ========== RESERVE ADAPTER ==========
//
// The cases of the submit-deployed-amount guard branch (`arlai/sda_guard_cosmos`,
// `testing_reserve.rs`), for the Hub-only reserve registry.

const RESERVE_ADAPTER: &str = "reserve-adapter";

impl Suite {
    /// A basic adapter registered as on the live ATOM vault (Manual, Tracked), not yet the reserve.
    fn add_reserve_candidate(&mut self) -> Addr {
        self.add_basic_adapter(RESERVE_ADAPTER, DeploymentTracking::Tracked)
    }

    /// `add_reserve_candidate`, then switched to NotTracked so it can become the reserve.
    fn add_not_tracked_reserve_candidate(&mut self) -> Addr {
        let address = self.add_reserve_candidate();
        self.set_tracking(RESERVE_ADAPTER, DeploymentTracking::NotTracked)
            .unwrap();
        address
    }

    /// A basic adapter registered as `name`, Manual, with the given tracking.
    fn add_basic_adapter(&mut self, name: &str, tracking: DeploymentTracking) -> Addr {
        let admin = self.admin.clone();
        let code = self
            .app
            .store_code(Box::new(ContractWrapper::new_with_empty(
                basic_adapter_cosmoshub::contract::execute,
                basic_adapter_cosmoshub::contract::instantiate,
                basic_adapter_cosmoshub::contract::query,
            )));
        let address = self
            .app
            .instantiate_contract(
                code,
                admin.clone(),
                &basic_adapter_cosmoshub::msg::InstantiateMsg {
                    admins: vec![admin.to_string()],
                    initial_depositors: vec![self.vault.to_string()],
                },
                &[],
                name,
                None,
            )
            .unwrap();
        self.execute(
            &admin,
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
        address
    }

    fn set_tracking(&mut self, name: &str, tracking: DeploymentTracking) -> AnyResult<AppResponse> {
        let admin = self.admin.clone();
        self.execute(
            &admin,
            ExecuteMsg::SetAdapterDeploymentTracking {
                name: name.to_string(),
                deployment_tracking: tracking,
            },
            &[],
        )
    }

    fn reserve_adapter(&self) -> Option<String> {
        let res: interface::inflow_vault::ReserveAdapterResponse =
            self.query(QueryMsg::ReserveAdapter {}).unwrap();
        res.adapter_name
    }

    fn set_reserve(&mut self, name: &str) -> AnyResult<AppResponse> {
        let admin = self.admin.clone();
        self.execute(
            &admin,
            ExecuteMsg::SetReserveAdapter {
                adapter_name: name.to_string(),
            },
            &[],
        )
    }

    fn move_reserve(
        &mut self,
        sender: &Addr,
        direction: interface::inflow_vault::ReserveMoveDirection,
        amount: u128,
    ) -> AnyResult<AppResponse> {
        self.execute(
            sender,
            ExecuteMsg::MoveReserve {
                direction,
                amount: Uint128::new(amount),
            },
            &[],
        )
    }
}

fn event_attr(res: &AppResponse, key: &str) -> String {
    res.events
        .iter()
        .flat_map(|e| e.attributes.iter())
        .find(|a| a.key == key)
        .map(|a| a.value.clone())
        .unwrap_or_else(|| panic!("no attribute {key}"))
}

#[test]
fn reserve_today_keeps_working_until_set() {
    // The migration sets no reserve: the reserve-adapter is a plain Tracked adapter.
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(100_000);
    let reserve = suite.add_reserve_candidate();
    let admin = suite.admin.clone();
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositToAdapter {
                adapter_name: RESERVE_ADAPTER.to_string(),
                amount: Uint128::new(1_000),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.balance(&reserve, ATOM), 1_000);
    assert_eq!(suite.deployed_amount(), 1_000);
    let res: interface::inflow_vault::ReserveAdapterResponse =
        suite.query(QueryMsg::ReserveAdapter {}).unwrap();
    assert_eq!(res.adapter_name, None);
}

#[test]
fn reserve_is_excluded_from_the_pool_value() {
    let mut suite = Suite::new(Decimal::one(), Decimal::zero());
    suite.register_port(None);
    suite.deposit_atom(100_000);
    let admin = suite.admin.clone();

    // A second hATOM adapter, NotTracked, holding 5,000 hATOM of the vault: counted live.
    let port_code = suite
        .app
        .store_code(Box::new(ContractWrapper::new_with_empty(
            hatom_port_adapter_cosmoshub::contract::execute,
            hatom_port_adapter_cosmoshub::contract::instantiate,
            hatom_port_adapter_cosmoshub::contract::query,
        )));
    let spare = suite
        .app
        .instantiate_contract(
            port_code,
            admin.clone(),
            &hatom_port_adapter_cosmoshub::msg::InstantiateMsg {
                admins: vec![admin.to_string()],
                depositor: Some(suite.vault.to_string()),
                hatom_contract: suite.hatom.to_string(),
                fee_curve: fee_curve(),
                fee_recipient: suite.fee_recipient.to_string(),
                operator: None,
                reference_limits: hatom_port_adapter_cosmoshub::fee::ReferenceLimits {
                    max_step: Decimal::percent(25),
                    min_interval_seconds: 86_400,
                },
            },
            &[],
            "spare",
            None,
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::RegisterAdapter {
                name: "spare".to_string(),
                address: spare.to_string(),
                description: None,
                allocation_mode: AllocationMode::Manual,
                deployment_tracking: DeploymentTracking::NotTracked,
            },
            &[],
        )
        .unwrap();
    suite
        .app
        .send_tokens(
            admin.clone(),
            suite.vault.clone(),
            &[Coin::new(5_000u128, HATOM)],
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositToAdapterInDenom {
                adapter_name: "spare".to_string(),
                denom: HATOM.to_string(),
                amount: Uint128::new(5_000),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.pool().total_pool_value.u128(), 105_000);

    suite.set_reserve("spare").unwrap();
    assert_eq!(suite.pool().total_pool_value.u128(), 100_000);

    let admin = suite.admin.clone();
    suite
        .execute(&admin, ExecuteMsg::ClearReserveAdapter {}, &[])
        .unwrap();
    assert_eq!(suite.pool().total_pool_value.u128(), 105_000);
}

#[test]
fn reserve_adapter_refuses_generic_fund_moves() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.register_port(None);
    suite.deposit_atom(100_000);
    suite.add_not_tracked_reserve_candidate();
    suite.set_reserve(RESERVE_ADAPTER).unwrap();
    let admin = suite.admin.clone();

    let mut msgs = vec![
        ExecuteMsg::DepositToAdapter {
            adapter_name: RESERVE_ADAPTER.to_string(),
            amount: Uint128::new(10),
        },
        ExecuteMsg::WithdrawFromAdapter {
            adapter_name: RESERVE_ADAPTER.to_string(),
            amount: Uint128::new(10),
        },
        ExecuteMsg::DepositToAdapterInDenom {
            adapter_name: RESERVE_ADAPTER.to_string(),
            denom: HATOM.to_string(),
            amount: Uint128::new(10),
        },
        ExecuteMsg::WithdrawFromAdapterInDenom {
            adapter_name: RESERVE_ADAPTER.to_string(),
            denom: HATOM.to_string(),
            amount: Uint128::new(10),
        },
        ExecuteMsg::UnregisterAdapter {
            name: RESERVE_ADAPTER.to_string(),
        },
    ];
    // MoveAdapterFunds: the deposit denom, a port denom and another denom, reserve on either side.
    for denom in [ATOM, HATOM, "uother"] {
        msgs.push(ExecuteMsg::MoveAdapterFunds {
            from_adapter: RESERVE_ADAPTER.to_string(),
            to_adapter: TRACKED_ADAPTER.to_string(),
            coin: Coin::new(10u128, denom),
        });
        msgs.push(ExecuteMsg::MoveAdapterFunds {
            from_adapter: TRACKED_ADAPTER.to_string(),
            to_adapter: RESERVE_ADAPTER.to_string(),
            coin: Coin::new(10u128, denom),
        });
    }
    for msg in msgs {
        let err = suite
            .app
            .execute_contract(admin.clone(), suite.vault.clone(), &msg, &[])
            .unwrap_err();
        assert!(
            matches!(
                contract_error(err),
                ContractError::ReserveAdapterRestricted { .. }
            ),
            "{msg:?}"
        );
    }

    // The same move on another adapter still works, so the refusal is specific.
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositToAdapter {
                adapter_name: TRACKED_ADAPTER.to_string(),
                amount: Uint128::new(10),
            },
            &[],
        )
        .unwrap();
}

#[test]
fn reserve_must_be_manual_and_not_a_port() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(1_000);
    suite.add_not_tracked_reserve_candidate();
    let admin = suite.admin.clone();

    // Not registered.
    assert!(matches!(
        contract_error(suite.set_reserve("nope").unwrap_err()),
        ContractError::AdapterNotFound { .. }
    ));

    // Automated adapters can't be the reserve.
    suite
        .execute(
            &admin,
            ExecuteMsg::SetAdapterAllocationMode {
                name: TRACKED_ADAPTER.to_string(),
                allocation_mode: AllocationMode::Automated,
            },
            &[],
        )
        .unwrap();
    assert!(matches!(
        contract_error(suite.set_reserve(TRACKED_ADAPTER).unwrap_err()),
        ContractError::ReserveAdapterMustBeManual { .. }
    ));

    // The reserve can't become Automated.
    suite.set_reserve(RESERVE_ADAPTER).unwrap();
    let err = suite
        .execute(
            &admin,
            ExecuteMsg::SetAdapterAllocationMode {
                name: RESERVE_ADAPTER.to_string(),
                allocation_mode: AllocationMode::Automated,
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::ReserveAdapterMustBeManual { .. }
    ));

    // A port adapter can't be the reserve, and the reserve can't serve a port.
    suite.register_port(None);
    assert!(matches!(
        contract_error(suite.set_reserve(PORT_ADAPTER).unwrap_err()),
        ContractError::AdapterUsedByPort { .. }
    ));

    // Only the whitelist sets it.
    let user = suite.user.clone();
    let err = suite
        .execute(
            &user,
            ExecuteMsg::SetReserveAdapter {
                adapter_name: RESERVE_ADAPTER.to_string(),
            },
            &[],
        )
        .unwrap_err();
    assert!(matches!(contract_error(err), ContractError::Unauthorized));

    // Clearing gives the generic paths back.
    suite
        .execute(&admin, ExecuteMsg::ClearReserveAdapter {}, &[])
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositToAdapter {
                adapter_name: RESERVE_ADAPTER.to_string(),
                amount: Uint128::new(10),
            },
            &[],
        )
        .unwrap();
    assert!(matches!(
        contract_error(
            suite
                .execute(&admin, ExecuteMsg::ClearReserveAdapter {}, &[])
                .unwrap_err()
        ),
        ContractError::NoReserveAdapter
    ));
}

#[test]
fn a_tracked_adapter_is_refused_as_reserve() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.add_reserve_candidate();

    match contract_error(suite.set_reserve(RESERVE_ADAPTER).unwrap_err()) {
        ContractError::ReserveAdapterMustBeNotTracked { name } => {
            assert_eq!(name, RESERVE_ADAPTER)
        }
        other => panic!("unexpected {other:?}"),
    }
    // Nothing stored: the vault still has no reserve, and the adapter is unchanged.
    assert_eq!(suite.reserve_adapter(), None);
    let adapter: interface::inflow_vault::AdapterInfoResponse = suite
        .query(QueryMsg::AdapterInfo {
            name: RESERVE_ADAPTER.to_string(),
        })
        .unwrap();
    assert_eq!(
        adapter.info.deployment_tracking,
        DeploymentTracking::Tracked
    );
}

#[test]
fn a_not_tracked_adapter_is_accepted_as_reserve() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.add_basic_adapter("not-tracked", DeploymentTracking::NotTracked);

    suite.set_reserve("not-tracked").unwrap();
    assert_eq!(suite.reserve_adapter().as_deref(), Some("not-tracked"));
}

#[test]
fn a_tracked_adapter_is_accepted_as_reserve_once_not_tracked() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.add_reserve_candidate();
    assert!(matches!(
        contract_error(suite.set_reserve(RESERVE_ADAPTER).unwrap_err()),
        ContractError::ReserveAdapterMustBeNotTracked { .. }
    ));

    suite
        .set_tracking(RESERVE_ADAPTER, DeploymentTracking::NotTracked)
        .unwrap();
    suite.set_reserve(RESERVE_ADAPTER).unwrap();
    assert_eq!(suite.reserve_adapter().as_deref(), Some(RESERVE_ADAPTER));
}

#[test]
fn a_second_reserve_is_refused_until_the_first_is_cleared() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.add_not_tracked_reserve_candidate();
    suite
        .set_tracking(TRACKED_ADAPTER, DeploymentTracking::NotTracked)
        .unwrap();
    let admin = suite.admin.clone();

    suite.set_reserve(RESERVE_ADAPTER).unwrap();

    // Set again, the same adapter or another one: refused, naming the current reserve.
    for name in [RESERVE_ADAPTER, TRACKED_ADAPTER] {
        match contract_error(suite.set_reserve(name).unwrap_err()) {
            ContractError::ReserveAdapterAlreadyExists { existing } => {
                assert_eq!(existing, RESERVE_ADAPTER)
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let res: interface::inflow_vault::ReserveAdapterResponse =
        suite.query(QueryMsg::ReserveAdapter {}).unwrap();
    assert_eq!(res.adapter_name.as_deref(), Some(RESERVE_ADAPTER));

    // Clear, then set another one: accepted.
    suite
        .execute(&admin, ExecuteMsg::ClearReserveAdapter {}, &[])
        .unwrap();
    suite.set_reserve(TRACKED_ADAPTER).unwrap();
    let res: interface::inflow_vault::ReserveAdapterResponse =
        suite.query(QueryMsg::ReserveAdapter {}).unwrap();
    assert_eq!(res.adapter_name.as_deref(), Some(TRACKED_ADAPTER));
}

#[test]
fn move_reserve_only_by_the_control_center() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(1_000);
    suite.add_not_tracked_reserve_candidate();
    suite.set_reserve(RESERVE_ADAPTER).unwrap();
    for sender in [suite.admin.clone(), suite.user.clone()] {
        let err = suite
            .move_reserve(
                &sender,
                interface::inflow_vault::ReserveMoveDirection::ToReserve,
                10,
            )
            .unwrap_err();
        assert!(matches!(contract_error(err), ContractError::Unauthorized));
    }
}

#[test]
fn move_reserve_shrinks_to_what_is_available_and_never_touches_the_deployed_amount() {
    use interface::inflow_vault::ReserveMoveDirection::{FromReserve, ToReserve};

    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(1_000);
    let reserve = suite.add_not_tracked_reserve_candidate();
    suite.set_reserve(RESERVE_ADAPTER).unwrap();
    let cc = suite.control_center.clone();
    let admin = suite.admin.clone();
    let user = suite.user.clone();
    let shares = suite.shares_denom.clone();

    // A queued withdrawal of 970 reserves that much of the vault's balance: deploy 900 first
    // so the 970 can't be paid at once, then return the 900.
    suite
        .execute(
            &admin,
            ExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(900),
            },
            &[],
        )
        .unwrap();
    suite
        .execute(
            &user,
            ExecuteMsg::Withdraw { on_behalf_of: None },
            &[Coin::new(970u128, shares.as_str())],
        )
        .unwrap();
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositFromDeployment {},
            &[Coin::new(900u128, ATOM)],
        )
        .unwrap();
    assert_eq!(suite.balance(&suite.vault.clone(), ATOM), 1_000);
    let deployed = suite.deployed_amount();

    // Works while paused, moves only 30, no deployed amount update.
    suite.execute(&admin, ExecuteMsg::Pause {}, &[]).unwrap();
    let res = suite.move_reserve(&cc, ToReserve, 1_000).unwrap();
    assert_eq!(event_attr(&res, "amount_moved"), "30");
    assert_eq!(suite.balance(&reserve, ATOM), 30);
    assert_eq!(suite.deployed_amount(), deployed);

    // Back: shrinks to the adapter's balance.
    let res = suite.move_reserve(&cc, FromReserve, 120).unwrap();
    assert_eq!(event_attr(&res, "amount_moved"), "30");
    assert_eq!(suite.balance(&reserve, ATOM), 0);
    assert_eq!(suite.deployed_amount(), deployed);

    // Nothing available: nothing moves, no error.
    let res = suite.move_reserve(&cc, FromReserve, 500).unwrap();
    assert_eq!(event_attr(&res, "amount_moved"), "0");
}

#[test]
fn move_reserve_without_a_reserve_adapter_errors() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(1_000);
    let cc = suite.control_center.clone();
    let err = suite
        .move_reserve(
            &cc,
            interface::inflow_vault::ReserveMoveDirection::ToReserve,
            10,
        )
        .unwrap_err();
    assert!(matches!(
        contract_error(err),
        ContractError::NoReserveAdapter
    ));
}

// ========== MIGRATION ==========

#[test]
fn migration_from_the_deployed_version_adds_no_port_and_no_reserve() {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(100_000);
    let reserve = suite.add_reserve_candidate();
    let admin = suite.admin.clone();
    let vault = suite.vault.clone();

    // The live ATOM vault runs vault-cosmoshub 3.6.17 (code 752).
    cw2::set_contract_version(
        suite.app.contract_storage_mut(&vault).as_mut(),
        "vault-cosmoshub",
        "3.6.17",
    )
    .unwrap();
    let code_id = suite
        .app
        .wrap()
        .query_wasm_contract_info(&vault)
        .unwrap()
        .code_id;
    suite
        .app
        .migrate_contract(
            admin.clone(),
            vault.clone(),
            &crate::migration::migrate::MigrateMsg {},
            code_id,
        )
        .unwrap();
    let version = cw2::query_contract_info(&suite.app.wrap(), vault.to_string()).unwrap();
    assert_eq!(version.version, crate::contract::CONTRACT_VERSION);

    let ports: interface::inflow_vault::PortsResponse = suite.query(QueryMsg::Ports {}).unwrap();
    assert!(ports.ports.is_empty());
    let reserve_res: interface::inflow_vault::ReserveAdapterResponse =
        suite.query(QueryMsg::ReserveAdapter {}).unwrap();
    assert_eq!(reserve_res.adapter_name, None);

    // Today's flows: deposit, instant withdraw, the reserve adapter's DepositToAdapter.
    suite.deposit_atom(1_000);
    suite
        .execute(
            &admin,
            ExecuteMsg::DepositToAdapter {
                adapter_name: RESERVE_ADAPTER.to_string(),
                amount: Uint128::new(500),
            },
            &[],
        )
        .unwrap();
    assert_eq!(suite.balance(&reserve, ATOM), 500);
    assert_eq!(suite.pool().total_pool_value.u128(), 101_000);

    // Migrating twice to the same version is refused.
    assert!(suite
        .app
        .migrate_contract(
            admin,
            vault,
            &crate::migration::migrate::MigrateMsg {},
            code_id
        )
        .is_err());
}

// ========== ENTRY FEE AGAINST THE REFERENCE (audit M-1) ==========

fn mint(suite: &mut Suite, to: &Addr, amount: u128, denom: &str) {
    suite
        .app
        .sudo(
            BankSudo::Mint {
                to_address: to.to_string(),
                amount: vec![Coin::new(amount, denom)],
            }
            .into(),
        )
        .unwrap();
}

fn attr_u128(res: &AppResponse, key: &str) -> u128 {
    res.events
        .iter()
        .flat_map(|e| e.attributes.iter())
        .find(|a| a.key == key)
        .unwrap_or_else(|| panic!("no {key} attribute"))
        .value
        .parse()
        .unwrap()
}

/// Pool of 500,000 ATOM (shares 1:1), port at 1.25 with `entrant` as the allowed depositor,
/// fee curve reference 500,000 (target 10%, band 5%, slope 0.5, max fee 5%), and 200,000
/// hATOM for the entrant.
fn fee_suite() -> (Suite, Addr) {
    let mut suite = Suite::new(dec("1.25"), Decimal::zero());
    suite.deposit_atom(500_000);
    suite.register_port(None);
    let entrant = suite.app.api().addr_make("entrant");
    suite.enable_port(Some(&entrant), 5_000_000);
    suite.set_fee_reference(500_000);
    mint(&mut suite, &entrant, 200_000, HATOM);
    (suite, entrant)
}

/// hATOM entry: (fee, shares minted).
fn hatom_entry(suite: &mut Suite, entrant: &Addr, amount: u128) -> (u128, u128) {
    let res = suite
        .execute(
            entrant,
            ExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(amount, HATOM)],
        )
        .unwrap();
    (
        attr_u128(&res, "fee"),
        attr_u128(&res, "vault_shares_minted"),
    )
}

/// 200,000 hATOM = 250,000: the held value goes from 0 to 50% of the reference. Free up to
/// 75,000, 2.5% on average up to 125,000 (1,250), 5% above (6,250).
const HONEST_FEE: u128 = 7_500;
const HONEST_SHARES: u128 = 242_500;

fn shares_value(suite: &Suite, shares: u128) -> u128 {
    suite
        .query::<Uint128>(QueryMsg::SharesEquivalentValue {
            shares: Uint128::new(shares),
        })
        .unwrap()
        .u128()
}

/// The fee recipient's shares after `fee_suite()`'s entry: worth the fee.
fn assert_fee_went_to_the_recipient(suite: &Suite) {
    let recipient_shares = suite.balance(&suite.fee_recipient.clone(), &suite.shares_denom.clone());
    assert_eq!(recipient_shares, HONEST_FEE);
    assert_eq!(shares_value(suite, recipient_shares), HONEST_FEE);
}

#[test]
fn entry_fee_is_the_same_when_wrapped_in_an_atom_deposit_and_withdrawal() {
    let (mut honest, entrant) = fee_suite();
    assert_eq!(
        hatom_entry(&mut honest, &entrant, 200_000),
        (HONEST_FEE, HONEST_SHARES)
    );
    assert_fee_went_to_the_recipient(&honest);
    // The entrant pays the whole fee: its shares are worth the entry less the fee.
    assert_eq!(shares_value(&honest, HONEST_SHARES), 250_000 - HONEST_FEE);

    // The audit's scenario: 920,000 ATOM deposited first (pool 1,420,000), the entry, then the
    // ATOM withdrawn in the same transaction. The fee doesn't depend on the pool value, and it
    // goes to the fee recipient, not to the holders of the moment: the temporary deposit gets
    // back exactly what it put in.
    let (mut s, entrant) = fee_suite();
    mint(&mut s, &entrant, 920_000, ATOM);
    s.execute(
        &entrant,
        ExecuteMsg::Deposit { on_behalf_of: None },
        &[Coin::new(920_000u128, ATOM)],
    )
    .unwrap();
    let shares_denom = s.shares_denom.clone();
    let free_shares = s.balance(&entrant, &shares_denom);
    assert_eq!(
        hatom_entry(&mut s, &entrant, 200_000),
        (HONEST_FEE, HONEST_SHARES)
    );
    s.execute(
        &entrant,
        ExecuteMsg::Withdraw { on_behalf_of: None },
        &[Coin::new(free_shares, shares_denom.as_str())],
    )
    .unwrap();
    assert_eq!(s.balance(&entrant, ATOM), 920_000);
    assert_eq!(shares_value(&s, HONEST_SHARES), 250_000 - HONEST_FEE);
    assert_fee_went_to_the_recipient(&s);
}

#[test]
fn a_third_party_atom_deposit_around_an_entry_gains_nothing() {
    let (mut s, entrant) = fee_suite();
    let third = s.app.api().addr_make("third");
    mint(&mut s, &third, 1_000_000, ATOM);
    s.execute(
        &third,
        ExecuteMsg::Deposit { on_behalf_of: None },
        &[Coin::new(1_000_000u128, ATOM)],
    )
    .unwrap();
    // Same fee and same shares as without the third party's deposit.
    assert_eq!(
        hatom_entry(&mut s, &entrant, 200_000),
        (HONEST_FEE, HONEST_SHARES)
    );
    let shares_denom = s.shares_denom.clone();
    s.execute(
        &third,
        ExecuteMsg::Withdraw { on_behalf_of: None },
        &[Coin::new(1_000_000u128, shares_denom.as_str())],
    )
    .unwrap();
    // It gets back exactly what it put in: no part of the fee.
    assert_eq!(s.balance(&third, ATOM), 1_000_000);
    assert_fee_went_to_the_recipient(&s);
}

#[test]
fn the_share_price_does_not_move_on_an_entry() {
    // Make the share price not 1 first: the rate rises after a first entry.
    let (mut s, entrant) = fee_suite();
    mint(&mut s, &entrant, 300_000, HATOM);
    hatom_entry(&mut s, &entrant, 100_000);
    s.set_rate(dec("1.3317"));

    for amount in [3u128, 7, 99_999, 150_001] {
        let before = s.pool();
        let (fee, shares) = hatom_entry(&mut s, &entrant, amount);
        let after = s.pool();
        let (p0, s0) = (
            before.total_pool_value.u128(),
            before.total_shares_issued.u128(),
        );
        let (p1, s1) = (
            after.total_pool_value.u128(),
            after.total_shares_issued.u128(),
        );
        // The price never falls: p1 / s1 >= p0 / s0.
        assert!(
            p1 * s0 >= p0 * s1,
            "price fell on {amount}: {p0}/{s0} -> {p1}/{s1}"
        );
        // And rises only by rounding (under four shares' worth), at the entrant's and the
        // recipient's expense: under one
        // share for each of the two mints, one unit for the fee rounded up, and one unit
        // between the quote's value (rounded down on the entry) and the pool's (rounded down on
        // the whole holding).
        let minted = s1 - s0;
        assert!(minted >= shares, "{amount}");
        let entered = p1 - p0;
        assert!(
            entered * s0 >= minted * p0 && entered * s0 - minted * p0 < 4 * p0,
            "{amount}: entered {entered}, minted {minted} (fee {fee})"
        );
    }
}

#[test]
fn a_split_entry_pays_the_same_fee() {
    let (mut s, entrant) = fee_suite();
    // 0 -> 125,000 held: 1,250; 125,000 -> 250,000: 6,250.
    let (fee_1, _) = hatom_entry(&mut s, &entrant, 100_000);
    let (fee_2, _) = hatom_entry(&mut s, &entrant, 100_000);
    assert_eq!((fee_1, fee_2), (1_250, 6_250));
    assert_eq!(fee_1 + fee_2, HONEST_FEE);
}
