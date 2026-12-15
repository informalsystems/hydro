//! Unit tests with a mocked vault (config and port queries) and mocked bank balances.

use cosmwasm_std::{
    from_json,
    testing::{message_info, mock_dependencies, mock_env, MockApi, MockQuerier, MockStorage},
    to_json_binary, Addr, BankMsg, Coin, ContractResult, CosmosMsg, Empty, Env, OwnedDeps, Reply,
    SubMsgResult, SystemError, SystemResult, Uint128, WasmMsg, WasmQuery,
};
use interface::inflow_vault::{
    Config as VaultConfig, ConfigResponse as VaultConfigResponse, ExecuteMsg as VaultExecuteMsg,
    PortInfo, QueryMsg as VaultQueryMsg,
};

use crate::{
    contract::{execute, instantiate, query, reply, DEPOSIT_REPLY_ID},
    error::ContractError,
    msg::{EntriesResponse, ExecuteMsg, InstantiateMsg, PositionResponse, QueryMsg},
    state::{Entry, ENTRIES, MAX_ENTRIES_PER_OWNER},
};

const PORT_DENOM: &str = "port";
const DEPOSIT_DENOM: &str = "base";
const SHARES: &str = "shares";
const HOLD: u64 = 1_000;

type Deps = OwnedDeps<MockStorage, MockApi, MockQuerier, Empty>;

fn mock_vault(querier: &mut MockQuerier, vault: Addr) {
    querier.update_wasm(move |request| {
        let WasmQuery::Smart { contract_addr, msg } = request else {
            return SystemResult::Err(SystemError::Unknown {});
        };
        if *contract_addr != vault.to_string() {
            return SystemResult::Err(SystemError::NoSuchContract {
                addr: contract_addr.clone(),
            });
        }
        let answer = match from_json::<VaultQueryMsg>(msg).unwrap() {
            VaultQueryMsg::Config {} => to_json_binary(&VaultConfigResponse {
                config: VaultConfig {
                    deposit_denom: DEPOSIT_DENOM.to_string(),
                    vault_shares_denom: SHARES.to_string(),
                    control_center_contract: Addr::unchecked("cc"),
                    token_info_provider_contract: None,
                    max_withdrawals_per_user: 10,
                },
            }),
            VaultQueryMsg::Port { denom } if denom == PORT_DENOM => to_json_binary(&PortInfo {
                denom,
                adapter: "port-adapter".to_string(),
                max: Uint128::MAX,
                allowed_depositor: None,
                entry_enabled: true,
                exit_enabled: true,
            }),
            _ => return SystemResult::Ok(ContractResult::Err("no port".to_string())),
        };
        SystemResult::Ok(ContractResult::Ok(answer.unwrap()))
    });
}

struct Setup {
    deps: Deps,
    env: Env,
    vault: Addr,
    alice: Addr,
}

fn setup() -> Setup {
    let mut deps = mock_dependencies();
    let vault = deps.api.addr_make("vault");
    let alice = deps.api.addr_make("alice");
    mock_vault(&mut deps.querier, vault.clone());
    let env = mock_env();
    instantiate(
        deps.as_mut(),
        env.clone(),
        message_info(&alice, &[]),
        InstantiateMsg {
            vault: vault.to_string(),
            denom: PORT_DENOM.to_string(),
            hold_seconds: HOLD,
        },
    )
    .unwrap();
    Setup {
        deps,
        env,
        vault,
        alice,
    }
}

impl Setup {
    /// A deposit through the lock, then the vault's reply with `shares` minted to the lock.
    fn deposit(&mut self, owner: &Addr, amount: u128, shares: u128) {
        let res = execute(
            self.deps.as_mut(),
            self.env.clone(),
            message_info(owner, &[Coin::new(amount, PORT_DENOM)]),
            ExecuteMsg::Deposit {},
        )
        .unwrap();
        assert_eq!(res.messages.len(), 1);
        assert_eq!(res.messages[0].id, DEPOSIT_REPLY_ID);

        let lock = self.env.contract.address.to_string();
        let before = self
            .deps
            .as_ref()
            .querier
            .query_balance(&lock, SHARES)
            .unwrap()
            .amount
            .u128();
        self.deps
            .querier
            .bank
            .update_balance(&lock, vec![Coin::new(before + shares, SHARES)]);
        #[allow(deprecated)]
        reply(
            self.deps.as_mut(),
            self.env.clone(),
            Reply {
                id: DEPOSIT_REPLY_ID,
                payload: Default::default(),
                gas_used: 0,
                result: SubMsgResult::Ok(cosmwasm_std::SubMsgResponse {
                    events: vec![],
                    data: None,
                    msg_responses: vec![],
                }),
            },
        )
        .unwrap();
    }

    fn run(
        &mut self,
        owner: &Addr,
        msg: ExecuteMsg,
    ) -> Result<cosmwasm_std::Response, ContractError> {
        execute(
            self.deps.as_mut(),
            self.env.clone(),
            message_info(owner, &[]),
            msg,
        )
    }

    fn withdraw(
        &mut self,
        owner: &Addr,
        shares: u128,
        denom: &str,
    ) -> Result<cosmwasm_std::Response, ContractError> {
        self.run(
            owner,
            ExecuteMsg::Withdraw {
                shares: Uint128::new(shares),
                denom: denom.to_string(),
            },
        )
    }

    fn position(&self, owner: &Addr) -> PositionResponse {
        from_json(
            query(
                self.deps.as_ref(),
                self.env.clone(),
                QueryMsg::Position {
                    owner: owner.to_string(),
                },
            )
            .unwrap(),
        )
        .unwrap()
    }

    fn entry_shares(&self, owner: &Addr) -> Vec<(u64, u128)> {
        let res: EntriesResponse = from_json(
            query(
                self.deps.as_ref(),
                self.env.clone(),
                QueryMsg::Entries {
                    owner: owner.to_string(),
                    start_after: None,
                    limit: None,
                },
            )
            .unwrap(),
        )
        .unwrap();
        res.entries
            .into_iter()
            .map(|e| (e.id, e.shares.u128()))
            .collect()
    }

    fn advance(&mut self, seconds: u64) {
        self.env.block.time = self.env.block.time.plus_seconds(seconds);
    }
}

fn vault_call(res: &cosmwasm_std::Response) -> (VaultExecuteMsg, Vec<Coin>) {
    match &res.messages[0].msg {
        CosmosMsg::Wasm(WasmMsg::Execute { msg, funds, .. }) => {
            (from_json(msg).unwrap(), funds.clone())
        }
        other => panic!("unexpected message {other:?}"),
    }
}

#[test]
fn instantiate_reads_the_vault_and_checks_the_port() {
    let s = setup();
    let config: crate::state::Config =
        from_json(query(s.deps.as_ref(), s.env.clone(), QueryMsg::Config {}).unwrap()).unwrap();
    assert_eq!(config.vault, s.vault);
    assert_eq!(config.deposit_denom, DEPOSIT_DENOM);
    assert_eq!(config.shares_denom, SHARES);
    assert_eq!(config.hold_seconds, HOLD);

    let mut deps = mock_dependencies();
    let vault = deps.api.addr_make("vault");
    mock_vault(&mut deps.querier, vault.clone());
    let info = message_info(&s.alice, &[]);
    let msg = |denom: &str, hold_seconds| InstantiateMsg {
        vault: vault.to_string(),
        denom: denom.to_string(),
        hold_seconds,
    };
    assert_eq!(
        instantiate(deps.as_mut(), mock_env(), info.clone(), msg(PORT_DENOM, 0)).unwrap_err(),
        ContractError::InvalidHold {}
    );
    assert_eq!(
        instantiate(deps.as_mut(), mock_env(), info, msg("other", HOLD)).unwrap_err(),
        ContractError::NoPort {
            denom: "other".to_string()
        }
    );
}

#[test]
fn deposit_sends_the_port_denom_to_the_vault_for_the_lock_and_records_one_entry() {
    let mut s = setup();
    let alice = s.alice.clone();
    let res = execute(
        s.deps.as_mut(),
        s.env.clone(),
        message_info(&alice, &[Coin::new(500u128, PORT_DENOM)]),
        ExecuteMsg::Deposit {},
    )
    .unwrap();
    let (msg, funds) = vault_call(&res);
    assert_eq!(
        msg,
        VaultExecuteMsg::Deposit {
            on_behalf_of: Some(s.env.contract.address.to_string())
        }
    );
    assert_eq!(funds, vec![Coin::new(500u128, PORT_DENOM)]);

    // Only the port denom, alone.
    for funds in [
        vec![Coin::new(5u128, DEPOSIT_DENOM)],
        vec![],
        vec![
            Coin::new(5u128, PORT_DENOM),
            Coin::new(5u128, DEPOSIT_DENOM),
        ],
    ] {
        assert!(matches!(
            execute(
                s.deps.as_mut(),
                s.env.clone(),
                message_info(&alice, &funds),
                ExecuteMsg::Deposit {}
            )
            .unwrap_err(),
            ContractError::Payment(_)
        ));
    }

    // Shares already in the lock (from elsewhere) are not counted in the entry.
    let lock = s.env.contract.address.to_string();
    s.deps
        .querier
        .bank
        .update_balance(&lock, vec![Coin::new(7u128, SHARES)]);
    s.deposit(&alice, 500, 400);
    let entries: EntriesResponse = from_json(
        query(
            s.deps.as_ref(),
            s.env.clone(),
            QueryMsg::Entries {
                owner: alice.to_string(),
                start_after: None,
                limit: None,
            },
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(entries.entries.len(), 1);
    assert_eq!(entries.entries[0].shares.u128(), 400);
    assert_eq!(
        entries.entries[0].release,
        s.env.block.time.plus_seconds(HOLD)
    );
    assert!(!entries.entries[0].matured);
}

#[test]
fn a_deposit_minting_no_shares_fails() {
    let mut s = setup();
    let alice = s.alice.clone();
    execute(
        s.deps.as_mut(),
        s.env.clone(),
        message_info(&alice, &[Coin::new(500u128, PORT_DENOM)]),
        ExecuteMsg::Deposit {},
    )
    .unwrap();
    #[allow(deprecated)]
    let err = reply(
        s.deps.as_mut(),
        s.env.clone(),
        Reply {
            id: DEPOSIT_REPLY_ID,
            payload: Default::default(),
            gas_used: 0,
            result: SubMsgResult::Ok(cosmwasm_std::SubMsgResponse {
                events: vec![],
                data: None,
                msg_responses: vec![],
            }),
        },
    )
    .unwrap_err();
    assert_eq!(err, ContractError::NoSharesMinted {});
}

#[test]
fn entries_per_owner_are_capped() {
    let mut s = setup();
    let alice = s.alice.clone();
    for _ in 0..MAX_ENTRIES_PER_OWNER {
        s.deposit(&alice, 10, 10);
    }
    let err = execute(
        s.deps.as_mut(),
        s.env.clone(),
        message_info(&alice, &[Coin::new(10u128, PORT_DENOM)]),
        ExecuteMsg::Deposit {},
    )
    .unwrap_err();
    assert_eq!(
        err,
        ContractError::TooManyEntries {
            max: MAX_ENTRIES_PER_OWNER
        }
    );

    // Exiting one entry in full frees a slot.
    s.withdraw(&alice, 10, PORT_DENOM).unwrap();
    s.deposit(&alice, 10, 10);
}

#[test]
fn exit_in_the_port_denom_takes_held_entries_oldest_first() {
    let mut s = setup();
    let alice = s.alice.clone();
    s.deposit(&alice, 100, 100);
    s.advance(10);
    s.deposit(&alice, 200, 200);
    s.advance(10);
    s.deposit(&alice, 300, 300);

    let res = s.withdraw(&alice, 250, PORT_DENOM).unwrap();
    let (msg, funds) = vault_call(&res);
    assert_eq!(
        msg,
        VaultExecuteMsg::WithdrawInDenom {
            denom: PORT_DENOM.to_string(),
            on_behalf_of: Some(alice.to_string()),
        }
    );
    assert_eq!(funds, vec![Coin::new(250u128, SHARES)]);
    // The first entry is gone, the second keeps its release time with what is left.
    assert_eq!(s.entry_shares(&alice), vec![(1, 50), (2, 300)]);
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "entry_ids" && a.value == "0,1"));

    assert_eq!(
        s.withdraw(&alice, 351, PORT_DENOM).unwrap_err(),
        ContractError::InsufficientShares {
            requested: Uint128::new(351),
            available: Uint128::new(350)
        }
    );
    assert_eq!(s.entry_shares(&alice), vec![(1, 50), (2, 300)]);
}

#[test]
fn exit_in_the_deposit_denom_takes_matured_entries_only() {
    let mut s = setup();
    let alice = s.alice.clone();
    s.deposit(&alice, 100, 100);
    s.advance(HOLD / 2);
    s.deposit(&alice, 200, 200);

    // Nothing matured yet.
    assert_eq!(
        s.withdraw(&alice, 1, DEPOSIT_DENOM).unwrap_err(),
        ContractError::InsufficientShares {
            requested: Uint128::one(),
            available: Uint128::zero()
        }
    );

    // The first entry matures; the second is still held.
    s.advance(HOLD / 2);
    assert_eq!(
        s.withdraw(&alice, 101, DEPOSIT_DENOM).unwrap_err(),
        ContractError::InsufficientShares {
            requested: Uint128::new(101),
            available: Uint128::new(100)
        }
    );
    let res = s.withdraw(&alice, 60, DEPOSIT_DENOM).unwrap();
    let (msg, funds) = vault_call(&res);
    assert_eq!(
        msg,
        VaultExecuteMsg::Withdraw {
            on_behalf_of: Some(alice.to_string())
        }
    );
    assert_eq!(funds, vec![Coin::new(60u128, SHARES)]);
    assert_eq!(s.entry_shares(&alice), vec![(0, 40), (1, 200)]);
}

#[test]
fn matured_exits_skip_an_unmatured_entry_with_a_lower_id() {
    let mut s = setup();
    let alice = s.alice.clone();
    let now = s.env.block.time;
    // Built in storage: entry 0 is still held, entries 1 and 2 have matured.
    for (id, shares, release) in [
        (0u64, 100u128, now.plus_seconds(HOLD)),
        (1, 50, now),
        (2, 30, now.minus_seconds(1)),
    ] {
        ENTRIES
            .save(
                s.deps.as_mut().storage,
                (&alice, id),
                &Entry {
                    shares: Uint128::new(shares),
                    release,
                },
            )
            .unwrap();
    }

    let res = s.withdraw(&alice, 60, DEPOSIT_DENOM).unwrap();
    let (_, funds) = vault_call(&res);
    assert_eq!(funds, vec![Coin::new(60u128, SHARES)]);
    assert!(res
        .attributes
        .iter()
        .any(|a| a.key == "entry_ids" && a.value == "1,2"));
    assert_eq!(s.entry_shares(&alice), vec![(0, 100), (2, 20)]);

    // The held entry is never taken in the deposit denom.
    assert_eq!(
        s.withdraw(&alice, 21, DEPOSIT_DENOM).unwrap_err(),
        ContractError::InsufficientShares {
            requested: Uint128::new(21),
            available: Uint128::new(20)
        }
    );
    let res = s.run(&alice, ExecuteMsg::Claim { shares: None }).unwrap();
    assert_eq!(
        res.messages[0].msg,
        CosmosMsg::Bank(BankMsg::Send {
            to_address: alice.to_string(),
            amount: vec![Coin::new(20u128, SHARES)]
        })
    );
    assert_eq!(s.entry_shares(&alice), vec![(0, 100)]);
}

#[test]
fn claim_moves_matured_shares_to_the_wallet() {
    let mut s = setup();
    let alice = s.alice.clone();
    s.deposit(&alice, 100, 100);
    s.advance(10);
    s.deposit(&alice, 200, 200);

    assert_eq!(
        s.run(&alice, ExecuteMsg::Claim { shares: None })
            .unwrap_err(),
        ContractError::ZeroAmount {}
    );

    s.advance(HOLD - 10);
    // Only the first entry has matured.
    assert_eq!(
        s.run(
            &alice,
            ExecuteMsg::Claim {
                shares: Some(Uint128::new(150))
            }
        )
        .unwrap_err(),
        ContractError::InsufficientShares {
            requested: Uint128::new(150),
            available: Uint128::new(100)
        }
    );
    let res = s
        .run(
            &alice,
            ExecuteMsg::Claim {
                shares: Some(Uint128::new(30)),
            },
        )
        .unwrap();
    assert_eq!(
        res.messages[0].msg,
        CosmosMsg::Bank(BankMsg::Send {
            to_address: alice.to_string(),
            amount: vec![Coin::new(30u128, SHARES)]
        })
    );
    let res = s.run(&alice, ExecuteMsg::Claim { shares: None }).unwrap();
    assert_eq!(
        res.messages[0].msg,
        CosmosMsg::Bank(BankMsg::Send {
            to_address: alice.to_string(),
            amount: vec![Coin::new(70u128, SHARES)]
        })
    );
    assert_eq!(s.entry_shares(&alice), vec![(1, 200)]);
}

#[test]
fn exits_refuse_other_denoms_zero_and_funds() {
    let mut s = setup();
    let alice = s.alice.clone();
    s.deposit(&alice, 100, 100);
    assert_eq!(
        s.withdraw(&alice, 10, "other").unwrap_err(),
        ContractError::InvalidDenom {
            denom: PORT_DENOM.to_string(),
            deposit_denom: DEPOSIT_DENOM.to_string(),
            requested: "other".to_string()
        }
    );
    assert_eq!(
        s.withdraw(&alice, 0, PORT_DENOM).unwrap_err(),
        ContractError::ZeroAmount {}
    );
    let err = execute(
        s.deps.as_mut(),
        s.env.clone(),
        message_info(&alice, &[Coin::new(1u128, SHARES)]),
        ExecuteMsg::Withdraw {
            shares: Uint128::new(10),
            denom: PORT_DENOM.to_string(),
        },
    )
    .unwrap_err();
    assert!(matches!(err, ContractError::Payment(_)));

    // Someone else's entries are not theirs.
    let bob = s.deps.api.addr_make("bob");
    assert!(matches!(
        s.withdraw(&bob, 10, PORT_DENOM).unwrap_err(),
        ContractError::InsufficientShares { .. }
    ));
}

#[test]
fn position_splits_held_and_matured() {
    let mut s = setup();
    let alice = s.alice.clone();
    s.deposit(&alice, 100, 100);
    s.advance(HOLD);
    s.deposit(&alice, 200, 200);

    let position = s.position(&alice);
    assert_eq!(position.matured_shares.u128(), 100);
    assert_eq!(position.held_shares.u128(), 200);
    assert_eq!(position.lock_shares.u128(), 300);
    assert_eq!(position.held.len(), 1);
    assert_eq!(position.held[0].id, 1);
    assert_eq!(
        position.held[0].release,
        s.env.block.time.plus_seconds(HOLD)
    );

    // Entries paginate by id.
    let page: EntriesResponse = from_json(
        query(
            s.deps.as_ref(),
            s.env.clone(),
            QueryMsg::Entries {
                owner: alice.to_string(),
                start_after: Some(0),
                limit: Some(5),
            },
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].id, 1);
}
