//! Pins the wire format of the vault's messages: the JSON of a shared message and of a Hub vault
//! message (ports, reserve adapter), for `execute` and `query`.

use cosmwasm_std::{from_json, to_json_string, Uint128};
use interface::inflow_vault::{ExecuteMsg, QueryMsg, ReserveMoveDirection};

fn assert_json<T>(msg: T, json: &str)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(to_json_string(&msg).unwrap(), json);
    assert_eq!(from_json::<T>(json).unwrap(), msg);
}

#[test]
fn execute_msg_json() {
    assert_json(
        ExecuteMsg::Deposit {
            on_behalf_of: Some("alice".to_string()),
        },
        r#"{"deposit":{"on_behalf_of":"alice"}}"#,
    );
    assert_json(ExecuteMsg::Pause {}, r#"{"pause":{}}"#);
    assert_json(
        ExecuteMsg::WithdrawInDenom {
            denom: "hatom".to_string(),
            on_behalf_of: None,
        },
        r#"{"withdraw_in_denom":{"denom":"hatom","on_behalf_of":null}}"#,
    );
    assert_json(
        ExecuteMsg::MoveReserve {
            direction: ReserveMoveDirection::ToReserve,
            amount: Uint128::new(5),
        },
        r#"{"move_reserve":{"direction":"to_reserve","amount":"5"}}"#,
    );
}

#[test]
fn query_msg_json() {
    assert_json(
        QueryMsg::SharesEquivalentValue {
            shares: Uint128::new(7),
        },
        r#"{"shares_equivalent_value":{"shares":"7"}}"#,
    );
    assert_json(
        QueryMsg::DryRunWithdrawInDenom {
            denom: "hatom".to_string(),
            shares: Uint128::new(7),
        },
        r#"{"dry_run_withdraw_in_denom":{"denom":"hatom","shares":"7"}}"#,
    );
    assert_json(QueryMsg::PoolInfo {}, r#"{"pool_info":{}}"#);
    assert_json(
        QueryMsg::MaxWithdrawInDenom {
            denom: "hatom".to_string(),
        },
        r#"{"max_withdraw_in_denom":{"denom":"hatom"}}"#,
    );
}

/// JSON that parses without serializing back to the same text.
#[test]
fn execute_msg_lenient_parsing() {
    // A missing optional field parses as `None`.
    assert_eq!(
        from_json::<ExecuteMsg>(r#"{"deposit":{}}"#).unwrap(),
        ExecuteMsg::Deposit { on_behalf_of: None }
    );
    // Unknown fields inside a variant are ignored (`deny_unknown_fields` on the enum doesn't reach
    // the variants' fields). This is why the exit in a port denom is its own message:
    // `withdraw {denom}` pays the deposit denom, while `withdraw_in_denom` fails on a vault that
    // doesn't know the denom.
    assert_eq!(
        from_json::<ExecuteMsg>(r#"{"withdraw":{"denom":"uhatom"}}"#).unwrap(),
        ExecuteMsg::Withdraw { on_behalf_of: None }
    );
}
