//! Integration tests on the Hub vault's cw-multi-test harness (`vault_cosmoshub::multitest`):
//! the real control center, the vault, the hATOM port adapter and a mock hATOM, plus the lock.

use cosmwasm_std::{Addr, Coin, Decimal, Uint128};
use cw_multi_test::{error::AnyResult, AppResponse, ContractWrapper, Executor};
use interface::inflow_vault::{
    ExecuteMsg as BaseExecuteMsg, QueryMsg as BaseQueryMsg, UserWithdrawalRequestsResponse,
};
use vault_cosmoshub::msg::HubExecuteMsg;
use vault_cosmoshub::multitest::{dec, Suite, ATOM, HATOM};

use crate::{
    error::ContractError,
    msg::{EntriesResponse, ExecuteMsg, InstantiateMsg, PositionResponse, QueryMsg},
};

/// The hold the lock is deployed with: 21 days.
const HOLD: u64 = 21 * 24 * 60 * 60;

struct LockSuite {
    suite: Suite,
    lock: Addr,
}

impl LockSuite {
    /// The vault with 500,000 of liquid deposit denom (shares 1:1), its port at rate 1.25, and
    /// the lock as the port's only depositor, entry and exit enabled.
    fn new() -> Self {
        let mut suite = Suite::new(dec("1.25"), Decimal::zero());
        suite.deposit_atom(500_000);
        suite.register_port(None);

        let code = suite.app.store_code(Box::new(
            ContractWrapper::new_with_empty(
                crate::contract::execute,
                crate::contract::instantiate,
                crate::contract::query,
            )
            .with_reply_empty(crate::contract::reply),
        ));
        let admin = suite.admin.clone();
        let lock = suite
            .app
            .instantiate_contract(
                code,
                admin.clone(),
                &InstantiateMsg {
                    vault: suite.vault.to_string(),
                    denom: HATOM.to_string(),
                    hold_seconds: HOLD,
                },
                &[],
                "lock",
                Some(admin.to_string()),
            )
            .unwrap();
        suite.enable_port(Some(&lock), 5_000_000);
        LockSuite { suite, lock }
    }

    fn user(&self) -> Addr {
        self.suite.user.clone()
    }

    fn execute(
        &mut self,
        sender: &Addr,
        msg: ExecuteMsg,
        funds: &[Coin],
    ) -> AnyResult<AppResponse> {
        self.suite
            .app
            .execute_contract(sender.clone(), self.lock.clone(), &msg, funds)
    }

    fn deposit(&mut self, sender: &Addr, amount: u128) -> AnyResult<AppResponse> {
        self.execute(sender, ExecuteMsg::Deposit {}, &[Coin::new(amount, HATOM)])
    }

    fn withdraw(&mut self, sender: &Addr, shares: u128, denom: &str) -> AnyResult<AppResponse> {
        self.execute(
            sender,
            ExecuteMsg::Withdraw {
                shares: Uint128::new(shares),
                denom: denom.to_string(),
            },
            &[],
        )
    }

    fn position(&self, owner: &Addr) -> PositionResponse {
        self.suite
            .app
            .wrap()
            .query_wasm_smart(
                &self.lock,
                &QueryMsg::Position {
                    owner: owner.to_string(),
                },
            )
            .unwrap()
    }

    fn entries(&self, owner: &Addr) -> Vec<(u64, u128)> {
        let res: EntriesResponse = self
            .suite
            .app
            .wrap()
            .query_wasm_smart(
                &self.lock,
                &QueryMsg::Entries {
                    owner: owner.to_string(),
                    start_after: None,
                    limit: None,
                },
            )
            .unwrap();
        res.entries
            .into_iter()
            .map(|e| (e.id, e.shares.u128()))
            .collect()
    }

    fn shares(&self, address: &Addr) -> u128 {
        self.suite
            .balance(address, &self.suite.shares_denom.clone())
    }

    fn advance(&mut self, seconds: u64) {
        self.suite
            .app
            .update_block(|block| block.time = block.time.plus_seconds(seconds));
    }
}

fn lock_error(err: cw_multi_test::error::AnyError) -> ContractError {
    err.downcast::<ContractError>()
        .unwrap_or_else(|e| panic!("not a lock error: {e:?}"))
}

#[test]
fn an_entry_through_the_lock_holds_the_shares() {
    let mut s = LockSuite::new();
    let user = s.user();
    let port = s.suite.port.clone();
    let wallet_shares = s.shares(&user);
    let lock = s.lock.clone();

    // 8,000 hATOM at 1.25: 10,000 of value, under the band (no fee), 10,000 shares.
    s.deposit(&user, 8_000).unwrap();
    assert_eq!(s.shares(&lock), 10_000);
    assert_eq!(s.shares(&user), wallet_shares);
    assert_eq!(s.suite.balance(&port, HATOM), 8_000);
    assert_eq!(s.suite.pool().total_pool_value.u128(), 510_000);

    let position = s.position(&user);
    assert_eq!(position.wallet_shares.u128(), wallet_shares);
    assert_eq!(position.held_shares.u128(), 10_000);
    assert_eq!(position.matured_shares.u128(), 0);
    assert_eq!(position.redeemable_in_deposit_denom.u128(), wallet_shares);
    let now = s.suite.app.block_info().time;
    assert_eq!(position.held.len(), 1);
    assert_eq!(position.held[0].release, now.plus_seconds(HOLD));
}

#[test]
fn a_direct_hatom_deposit_is_refused() {
    let mut s = LockSuite::new();
    let user = s.user();
    let err = s
        .suite
        .base(
            &user,
            BaseExecuteMsg::Deposit { on_behalf_of: None },
            &[Coin::new(1_000u128, HATOM)],
        )
        .unwrap_err();
    assert!(err.root_cause().to_string().contains("may deposit"));

    // Deposits in the deposit denom stay open to everyone.
    s.suite.deposit_atom(1_000);
}

#[test]
fn exit_in_hatom_during_the_hold() {
    let mut s = LockSuite::new();
    let user = s.user();
    let lock = s.lock.clone();
    s.deposit(&user, 8_000).unwrap();
    let hatom_before = s.suite.balance(&user, HATOM);

    // 4,000 shares = 4,000 of value = 3,200 hATOM, paid to the owner from the port's holdings.
    s.withdraw(&user, 4_000, HATOM).unwrap();
    assert_eq!(s.suite.balance(&user, HATOM), hatom_before + 3_200);
    assert_eq!(s.shares(&lock), 6_000);
    assert_eq!(s.entries(&user), vec![(0, 6_000)]);
}

#[test]
fn an_atom_exit_during_the_hold_is_refused() {
    let mut s = LockSuite::new();
    let user = s.user();
    s.deposit(&user, 8_000).unwrap();
    s.advance(HOLD - 1);

    let err = s.withdraw(&user, 1, ATOM).unwrap_err();
    assert_eq!(
        lock_error(err),
        ContractError::InsufficientShares {
            requested: Uint128::one(),
            available: Uint128::zero()
        }
    );
    // Nor can the held shares be claimed to the wallet.
    let err = s
        .execute(&user, ExecuteMsg::Claim { shares: None }, &[])
        .unwrap_err();
    assert_eq!(lock_error(err), ContractError::ZeroAmount {});
    assert_eq!(s.entries(&user), vec![(0, 10_000)]);
}

#[test]
fn after_the_hold_an_atom_exit_and_a_claim() {
    let mut s = LockSuite::new();
    let user = s.user();
    let lock = s.lock.clone();
    s.deposit(&user, 8_000).unwrap();
    s.advance(HOLD);

    let position = s.position(&user);
    assert_eq!(position.matured_shares.u128(), 10_000);
    assert_eq!(position.held_shares.u128(), 0);
    assert!(position.held.is_empty());
    let wallet_shares = s.shares(&user);
    assert_eq!(
        position.redeemable_in_deposit_denom.u128(),
        wallet_shares + 10_000
    );

    // An exit in the deposit denom, paid at once from the vault's liquidity.
    let atom_before = s.suite.balance(&user, ATOM);
    s.withdraw(&user, 4_000, ATOM).unwrap();
    assert_eq!(s.suite.balance(&user, ATOM), atom_before + 4_000);

    // The rest goes to the wallet.
    s.execute(&user, ExecuteMsg::Claim { shares: None }, &[])
        .unwrap();
    assert_eq!(s.shares(&user), wallet_shares + 6_000);
    assert_eq!(s.shares(&lock), 0);
    assert!(s.entries(&user).is_empty());
}

#[test]
fn an_atom_exit_the_vault_cannot_pay_now_queues_for_the_owner() {
    let mut s = LockSuite::new();
    let user = s.user();
    s.deposit(&user, 8_000).unwrap();
    s.advance(HOLD);

    // Deploy all liquid deposit denom: the exit is queued by the vault, for the owner.
    let admin = s.suite.admin.clone();
    s.suite
        .base(
            &admin,
            BaseExecuteMsg::WithdrawForDeployment {
                amount: Uint128::new(500_000),
            },
            &[],
        )
        .unwrap();
    s.withdraw(&user, 4_000, ATOM).unwrap();

    let requests: UserWithdrawalRequestsResponse = s
        .suite
        .app
        .wrap()
        .query_wasm_smart(
            &s.suite.vault,
            &vault_cosmoshub::msg::QueryMsg::Base(BaseQueryMsg::UserWithdrawalRequests {
                address: user.to_string(),
                start_from: 0,
                limit: 10,
            }),
        )
        .unwrap();
    assert_eq!(requests.withdrawals.len(), 1);
    assert_eq!(requests.withdrawals[0].withdrawer, user);
    assert_eq!(requests.withdrawals[0].amount_to_receive.u128(), 4_000);
    assert_eq!(s.entries(&user), vec![(0, 6_000)]);
}

#[test]
fn several_entries_are_consumed_oldest_first() {
    let mut s = LockSuite::new();
    let user = s.user();
    let lock = s.lock.clone();

    // Three entries of 1,000, 2,000 and 3,000 shares, ten days apart.
    for amount in [800u128, 1_600, 2_400] {
        s.deposit(&user, amount).unwrap();
        s.advance(10 * 24 * 60 * 60);
    }
    assert_eq!(s.entries(&user), vec![(0, 1_000), (1, 2_000), (2, 3_000)]);

    // 30 days after the first entry: only it has matured.
    let position = s.position(&user);
    assert_eq!(position.matured_shares.u128(), 1_000);
    assert_eq!(position.held_shares.u128(), 5_000);
    let err = s.withdraw(&user, 1_001, ATOM).unwrap_err();
    assert!(matches!(
        lock_error(err),
        ContractError::InsufficientShares { .. }
    ));

    // An exit in hATOM takes the first entry and part of the second, which keeps its date.
    let release_of_second = s.position(&user).held[0].release;
    s.withdraw(&user, 1_500, HATOM).unwrap();
    assert_eq!(s.entries(&user), vec![(1, 1_500), (2, 3_000)]);
    assert_eq!(s.position(&user).held[0].release, release_of_second);

    // Another owner's entries are separate.
    let other = s.suite.admin.clone();
    s.deposit(&other, 800).unwrap();
    s.withdraw(&user, 1_500, HATOM).unwrap();
    assert_eq!(s.entries(&user), vec![(2, 3_000)]);
    assert_eq!(s.entries(&other), vec![(3, 1_000)]);
    assert_eq!(s.shares(&lock), 4_000);
}

#[test]
fn a_lock_exit_fails_whole_when_the_vault_refuses() {
    let mut s = LockSuite::new();
    let user = s.user();
    s.deposit(&user, 8_000).unwrap();

    // Exits in hATOM disabled at the vault: the lock's entry is left as it was.
    let admin = s.suite.admin.clone();
    let lock = s.lock.clone();
    s.suite
        .hub(
            &admin,
            HubExecuteMsg::UpdatePort {
                denom: HATOM.to_string(),
                max: Uint128::new(5_000_000),
                allowed_depositor: Some(lock.to_string()),
                entry_enabled: true,
                exit_enabled: false,
            },
            &[],
        )
        .unwrap();
    assert!(s.withdraw(&user, 1_000, HATOM).is_err());
    assert_eq!(s.entries(&user), vec![(0, 10_000)]);
}
