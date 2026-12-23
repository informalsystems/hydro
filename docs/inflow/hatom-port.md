# Inflow Hub vault: ports, the hATOM port adapter and the hATOM lock (M1)

Status: design note; decisions taken 2026-12-03 (section 10), the lock and the entry guard added 2026-12-10
(section 11), code on branch `arlai/inflow-hatom-port`. Scope: `contracts/inflow/vault-cosmoshub`, the hATOM port
adapter and the hATOM lock under `contracts/inflow`. Out of scope: the gate (M2), loyalty (M3), the Neutron `vault`
crate.
Source of the design: `migration-notes/projects/hatom-liquid-gate/design-multi-denom-2026-11-25.md` (M1, "Ports", "Lock contract",
"Port denoms in deployments", "Vault code check", "Migrating the other vaults").

## 0. Facts re-checked (2026-12-03)

| Fact | Result |
|---|---|
| Live Hub ATOM vault `cosmos1690hpscut3ltfkcm997fw2jws3tk0wkh7tnlntlavqkpg56hpdzsrjhy5r` | code 752, cw2 `vault-cosmoshub` 3.6.17; history: init 642, migrate 679, migrate 752 |
| Code 752 checksum `8B164E73…A0AD7F` | equals `vault_cosmoshub.wasm` in release v3.6.17 (`c3550b6c`) |
| Vault source between v3.6.17 and `origin/main` (`5b356edd`, workspace 3.6.18) | `contract.rs`, `msg.rs`, `state.rs`, interface: unchanged; only `testing.rs` (clippy) and the schema version string. The design doc was checked on `8a610417`: no vault source change since either |
| Code check facts (instant `Withdraw` all or nothing, available = balance minus funded queue plus `Automated` adapters, queue funding, `CancelWithdrawal`, deposits to `Automated` adapters, `query_total_adapter_positions` skips a failing adapter) | all still true on `origin/main` (`contract.rs` 373-565, 711-798, 1803-1869, 2349-2394) |
| Live adapters | unchanged: `reserve-adapter` (code 683) and `skip-adapter` (code 684), both `manual` + `tracked` |
| Live config | `deposit_denom` `uatom`, no token info provider, `max_withdrawals_per_user` 10; vault holds only `uatom` (3,762 ATOM) |
| hATOM `cosmos1uwn9dv2tqzw5kzqyvksjygukkguwdpqwyu5u0fn239jaeckczltq960spc` | code 846, denom `factory/cosmos1uwn9…960spc/hatom`, `rate {}` = 1.0015177 (supply 251,307 hATOM), not paused, `imbalance.max_fee_bps` 500; same admin as the vault |

Nothing found that changes the design. Two things the design doc did not cover, both below: the shared message
types (section 1) and the absence of any multi-test harness for the Hub vault (section 8).

## 1. Message surface: the shared interface problem

`interface::inflow_vault::{ExecuteMsg, QueryMsg}` is shared with the Neutron vault, which matches every variant
exhaustively (`contracts/inflow/vault/src/contract.rs` 160-229), and with the proxy. Any new variant or field there
(a `denom` on `Withdraw`, `RegisterPort`, a port query) does not compile in the Neutron crate without editing it.
The precedent (`SwapDepositDenom`, `MintForMigration`) added `=> Err(Unauthorized)` arms to the Neutron vault.

Options considered (the code does B: see D1 in section 10):
- **A. Hub-only messages (recommended here, not chosen).** `vault-cosmoshub/src/msg.rs` defines
  `#[serde(untagged)] enum ExecuteMsg { Base(interface ExecuteMsg), Port(PortExecuteMsg) }` and the same for
  `QueryMsg`. The existing JSON of every message is unchanged (parsed by `Base`); new messages are new names. The
  Neutron crate and the proxy are untouched. Cost: `Withdraw` keeps no `denom` field, so the exit in a port denom
  is a new message, `WithdrawInDenom { denom, on_behalf_of }`; the schema becomes an `anyOf` (ts-codegen to check).
- **B. Shared interface, as the design doc wrote it** (`Withdraw { on_behalf_of, denom: Option }`, new variants):
  needs a few `Unauthorized` arms and `{ on_behalf_of, .. }` patterns in the Neutron crate and a proxy constructor
  change. Excluded by this task's rule, so only if you lift it. **This is what the code does** (with
  `WithdrawInDenom` as its own message rather than a `denom` on `Withdraw`): see D1 in section 10.

## 2. Port registry (vault)

```rust
pub struct PortInfo {
    pub denom: String,
    pub adapter: String,               // name in ADAPTERS; must be Manual + NotTracked
    pub max: Uint128,                  // safety rail, in units of the denom (see D4)
    pub allowed_depositor: Option<Addr>,
    pub entry_enabled: bool,
    pub exit_enabled: bool,
}
pub const PORTS: Map<String /* denom */, PortInfo> = Map::new("ports");
```

- Messages (whitelist, like adapter management today): `RegisterPort`, `UpdatePort` (any field but `denom`),
  `UnregisterPort` (refused while the vault or any adapter still holds the denom).
- Checks at registration: denom differs from `deposit_denom` and the shares denom; the adapter is registered,
  `Manual` and `NotTracked`; the port answers `Rate {}`. `SetAdapterAllocationMode` / `SetAdapterDeploymentTracking`
  / `UnregisterAdapter` are refused for an adapter used by a port (an `Automated` port would be drained by instant
  ATOM exits; a `Tracked` one would be counted twice).
- `SwapDepositDenom` is refused while any port is registered.
- Queries: `Ports {}`, `Port { denom }`, `DryRunDepositInDenom { denom, amount }`, `DryRunWithdrawInDenom { denom,
  shares }`.

## 3. Generic port interface (new, `packages/interface/src/inflow_port.rs`)

A port adapter implements the standard adapter interface (`standard_action` / `standard_query`: `Deposit`,
`Withdraw`, `DepositorPosition`, `AvailableForDeposit`, depositors, admins) plus, under `port_action` /
`port_query`:

| Call | Answer / effect |
|---|---|
| `Rate {}` | `Decimal`: base denom per unit of the port denom |
| `QuoteEntry { amount, held, pool_value }` | `{ value, fee, fee_recipient }`: base value credited after the entry fee, the fee, and who receives the vault shares minted for the fee |
| `QuoteExit { value, held, pool_value }` | `{ amount, fee, base_needed }`: denom paid for `value`, and the base tokens the port needs sent along |
| `Release { amount, recipient }` (execute, vault only) | pays `amount` of the denom to `recipient`, using the base tokens attached |

`held` is the vault's whole holding of the denom before the operation (vault balance + adapters), `pool_value` the
control center's total pool value. The vault passes them so the curve is a pure function of its inputs and the
vault's own hATOM counts in the band. The hATOM port does not use `pool_value` (its fee is measured against an
admin-set reference, section 6); the field stays in the interface for other ports. The design doc's separate `Position {}` is dropped: the vault values
its holdings with the same `Rate`, so one rate is used for quotes and valuation (with the stored fallback of
section 5 when it fails).

## 4. Routing (vault)

**Deposit** (`Deposit { on_behalf_of }`, unchanged message), by the single coin's denom:
- `deposit_denom`: today's path, byte for byte.
- a port denom: refuse if paused, `!entry_enabled`, or `allowed_depositor` is set and `info.sender` differs (the
  sender, not `on_behalf_of`). Deposit cap check as today (the pool value already includes the coin, valued at the
  rate, see section 5). `QuoteEntry` gives `value`, `fee` and `fee_recipient`; the entrant gets `value × supply /
  (pool_value − gross)` shares and `fee_recipient` gets `fee × supply / (pool_value − gross)`, with `gross = amount
  × rate`: both at the share price before the entry, rounded down, so the share price never falls on an entry
  (section 6). Refuse if `held + amount > max`. Forward the coin to the port
  adapter with `Deposit {}` after checking its `AvailableForDeposit`. Mint shares to the recipient.
- any other denom: refused ("no port for denom").

**Withdraw in a port denom** (`WithdrawInDenom { denom, on_behalf_of }`, shares attached): refuse if paused or
`!exit_enabled`. `value` = shares value (as `Withdraw`). `QuoteExit` gives `amount` and `base_needed`; refuse if
`base_needed` > `get_balance_available_for_pending_withdrawals` (the instant-exit rule). Send `Release { amount,
recipient }` with `base_needed` ATOM, burn the shares. All or nothing, never queued (see D7).

**Deployment path:** `DepositFromDeployment` accepts a registered port denom: lowers the deployed amount by
`amount × rate` and forwards the coin to the port adapter (D9). Other deployment calls: see D8.

## 5. Valuation (vault `PoolInfo`)

For each registered port (enabled or not): `units = vault balance of the denom + the port adapter's bank balance
of the denom + Σ DepositorPosition { denom } over the other NotTracked adapters`; `value = units × rate`, rounded
down, added to `adapter_deposits_base_tokens`. Response fields unchanged, so the control center needs no change.
With no port registered the code path and the numbers are exactly today's. A port holding nothing adds zero
without reading its rate.

**Rate failure (2026-12-20, audit L-2).** A failing port must not freeze the deposit denom's paths on this vault
and on every other sub-vault of the control center (whose `PoolInfo` sums this one's). So:
- The vault stores each port's last good rate (`PORT_RATES`): `RegisterPort` stores the first one, and every
  execute path that values a port denom (`Deposit`, `Withdraw`, `CancelWithdrawal`, `WithdrawInDenom`,
  `DepositFromDeployment`, the `InDenom` deployment and adapter calls, `MoveAdapterFunds`) reads every port's live
  `Rate` and stores those that answer. Queries can't write, so `PoolInfo` uses the live rate when the port answers
  and the stored one otherwise. `UnregisterPort` removes it.
- Valuation (`PoolInfo`, `PortHoldings`, and through them the share price of ATOM deposits, withdrawals and
  cancellations): live rate, else the stored one.
- Entries and exits in the port denom, and the deployment paths that value it (`WithdrawForDeploymentInDenom`,
  `DepositFromDeployment` of it, moves to or from a `Tracked` adapter), use the live rate only: they are refused
  while it fails. Pulling the denom from a `NotTracked` adapter (the port) to the vault needs no rate and still works.
- The port adapter's holding is read with the vault's own bank balance query of the adapter, not with its
  `DepositorPosition`: the adapter answers its bank balance for its single depositor anyway (audit L-6), so the
  value is the same, and a failing or changed answer from the adapter (a failing query, or the vault unregistered
  as its depositor, audit L-3) changes nothing.
- Which way a stored rate errs: hATOM's rate rises with the staking yield and falls only after a slash. The stored
  rate is the one read by the vault's last execute path before the failure, so in the normal case it is slightly
  low: during the failure the pool is slightly undervalued, ATOM depositors get slightly more shares and ATOM
  withdrawers slightly less, by the yield on the hATOM held since that read (about 0.04% a day at a 15% yearly yield,
  times the hATOM share of the pool, which `max` bounds). After a slash it errs the other way, by the slash on the
  hATOM held. Both are small and short against freezing every deposit and withdrawal; when the rate answers
  again the next execute path stores it.
- Still a full stop: a port adapter or hATOM contract that runs out of gas in `Rate` (gas is not an error a query
  can catch), and a failing `DepositorPosition { denom }` of another `NotTracked` adapter (the live ATOM vault has
  none besides the port).
- Migration from code 752: `PORT_RATES` starts empty; the port is registered after the migration, so
  `RegisterPort` sets the first stored rate. Nothing else is needed.

## 6. hATOM port adapter (`contracts/inflow/hatom-port-adapter-cosmoshub`)

Self-contained like the other Hub adapters (skip, cctp, ibc-eureka): its own admins and depositor registry (one
depositor, the vault), `standard_action` / `standard_query` with hATOM-only deposits and withdrawals, plus:

- **Config:** `hatom_contract`, `hatom_denom`, `base_denom` (read from the hATOM `Config` at instantiate, so no
  constants are duplicated), the fee curve `{ reference, target, band, slope, max_fee }`, the fee recipient, the
  optional `operator`, the `reference_limits` `{ max_step, min_interval_seconds }` and `last_reference_update`
  (see "Who updates the curve" below). The hATOM query
  and response types (`Rate`, `RateResponse`, `SimulateMintNative`, `MintFromNative`) move from
  `h-token-info-provider/src/query.rs` into `packages/interface` and are shared by both contracts.
- **Rate:** the live hATOM `rate {}` (`exchange_rate`, `Decimal256` to `Decimal`). Not the h-token info provider's
  `RatioToBaseToken`, which is frozen per Hydro round. hATOM's rate never decreases and its rewards are released over
  at least 3.5 hours, so a live read can't be front-run around a compound.
- **Fee curve** (shares of a `reference` set by the admins and the operator, `s = held × rate / reference`): entry fee 0 while the share
  after the entry is at most `target + band`; above it the marginal fee rises linearly, `slope × (s − target − band)`,
  capped at `max_fee`, and the fee charged is the marginal fee integrated over the value entering (share after `x`
  entered: `(held + x) / reference`). `s` is linear in `x`, so the integral is exact (0, a linear ramp, then `max_fee`
  per unit), rounded up. Splitting an entry pays the same up to rounding (at most two units per part).
  `reference` is a value in the base denom (uatom, like `held × rate`), `> 0`; `target`, `band`, `slope` and
  `max_fee` keep their meaning as fractions of it. It is the pool size the hATOM share is measured against; the
  operator keeps it in step with the vault's size, within the limits the admins set (below).
  Why not the pool value (the first version, audit M-1 of 2026-12-19): the share was `(held + x) / (pool + x)` from
  the spot pool value, so an entrant could deposit ATOM just before its entry and withdraw it just after, in the
  same transaction, and pay no fee (and a third party could lower someone else's fee the same way). The reference
  moves only by an admin or operator message, and an operator update moves it by at most `max_step` and at most
  once per `min_interval_seconds`. The vault still passes `pool_value` in `QuoteEntry`; the port ignores it.
- **Fee recipient** (2026-12-20, audit M-1, option A): the fee goes to a fee recipient, not to whoever holds shares
  at the entry. With the fee left in the pool, an ATOM deposit held only around an entry received its pro-rata part
  of that entry's fee, so a large enough temporary deposit took back most of the entrant's own fee, or of someone
  else's. Now the hATOM stays in the vault (the pool gains the whole entry) and the vault mints shares for the fee
  to the recipient: the entrant gets shares for `value = gross − fee`, the recipient shares for `fee`, both at the
  share price before the entry and rounded down. The share price does not move on an entry, fee or not, except by
  rounding, which is always in favor of the holders (each mint rounds down, the fee rounds up). A temporary
  deposit gets back exactly what it put in. The recipient is in the adapter's config: required at instantiate
  (`fee_recipient`), changed by the admins with `custom_action: { update_fee_recipient: { fee_recipient } }`, and
  passed to the vault in every `QuoteEntry` answer (`fee_recipient`, a field of the shared port interface), which
  the vault validates. No shares are minted to it when the fee is 0. Events: `deposit_in_denom` gains
  `fee_recipient` and `fee_shares_minted`. `DryRunDepositInDenom`'s `shares` are the entrant's.
- **Who updates the curve** (2026-12-22). The admins (the Committee) change the whole curve, `reference` included,
  with `custom_action: { update_fee_curve: { fee_curve } }`, at any time and by any amount. An `operator` changes
  `reference` only, with `custom_action: { update_reference: { reference } }`, so it can follow the vault's size
  without a Committee proposal each time; `target`, `band`, `slope`, `max_fee` and the fee recipient stay
  admin-only. The operator's update is refused when:
  - the new value is outside `current × (1 − max_step)` to `current × (1 + max_step)`, inclusive, where `current`
    is the stored `reference` at the time of the call, whoever set it. In whole units of the base unit of the bond
    denom: the lower bound is rounded up, the upper bound down;
  - less than `min_interval_seconds` has passed since the operator's last update of `reference`
    (`last_reference_update`); the first operator update has no wait;
  - the new value is 0.

  The admins set the operator with `custom_action: { update_operator: { operator } }` (optional at instantiate;
  `null` clears it, and then only the admins change `reference`), and the limits with
  `custom_action: { update_reference_limits: { reference_limits: { max_step, min_interval_seconds } } }`
  (required at instantiate; `0 < max_step < 1`; `min_interval_seconds` has no lower bound, 0 turns off the wait:
  the limits are the Committee's choice; the team's values are 0.25 and 86400). An admin `update_fee_curve`
  is subject to neither limit and does not change `last_reference_update`. The interval belongs to the role: when
  the admins replace the operator, `last_reference_update` is kept, so the new operator waits for the rest of it.
  Events: `update_operator` (`operator`, or `none`), `update_reference_limits` (`max_step`,
  `min_interval_seconds`), `update_reference` (`previous_reference`, `reference`, `updated_at` in seconds).
- The curve, the recipient, the operator, the limits and `last_reference_update` are read back in
  `standard_query: { config: {} }`. Exit fee: see D2.
- **Release:** pays from the hATOM it holds; for the shortfall it calls `MintFromNative { recipient: self, min_out:
  shortfall }` with the ATOM attached, then sends `amount` to the recipient. Any surplus from the mint stays in the
  port (counted in the vault's value). `QuoteExit` sizes `base_needed` with hATOM's `SimulateMintNative`, so the
  imbalance fee of the mint is included (who bears it: D3).
- **Deposit / Withdraw / DepositorPosition:** the vault only (registered depositor); hATOM only
  (`AvailableForDeposit` answers 0 for other denoms, as `cctp-adapter-cosmoshub` does). `Withdraw` returns hATOM to
  the vault for operations.
- Holds no ATOM between transactions.

## 7. Migration, and what stays unchanged

- New code for `vault-cosmoshub`, workspace version bump, `MigrateMsg {}` unchanged in shape, so the BTC and USDC
  Hub vaults can migrate to the same code with no port. Storage: only the new `PORTS` map; `CONFIG`,
  `WITHDRAWAL_REQUESTS` and the rest keep their layout.
- ATOM vault: instantiate the hATOM port adapter (depositor = the vault), then in the same Committee proposal:
  migrate, `RegisterAdapter` (`Manual`, `NotTracked`), `RegisterPort` with `entry_enabled = exit_enabled = false`
  (D6).
- Unchanged for existing depositors: `Deposit` in ATOM, `Withdraw`, the queue, `CancelWithdrawal`, every existing
  query and response field, event attribute names on existing actions (the port paths emit `deposit_in_denom` /
  `withdraw_in_denom` actions with `denom`, `amount`, `value`, `fee`, so monitoring reading `deposit_amount` as ATOM
  is not misled). `PAYOUTS_HISTORY` records ATOM payouts only (its entries have no denom).
- Acceptance: the existing vault test suite passes unmodified; a migration test from 3.6.17-shaped state.

## 8. Tests

- Unit tests (mock querier, as `testing_adapters.rs` does): registry checks, routing, valuation, quotes, fee curve,
  `SwapDepositDenom` refusal, unchanged ATOM paths.
- Multi-test: there is no multi-test harness for the Hub vault today (it emits `TokenFactoryMsg`, and
  `cw-multi-test` is declared but unused in the inflow crates). New: a small tokenfactory `Module` (create denom,
  mint, burn, metadata), the real control center, the vault, the port adapter, and a mock hATOM contract (rate,
  `MintFromNative`, `SimulateMintNative`). Scenarios: an ATOM deposit; an hATOM deposit by the allowed depositor
  and a quote; an hATOM exit served from holdings and one that mints the shortfall; the port disabled by default
  refuses both; an unauthorized depositor refused; valuation counts hATOM in the vault and in the port.

## 9. Open decisions

- **D1. Message surface:** A (Hub-only untagged messages, `WithdrawInDenom`) or B (shared interface, touches the
  Neutron crate). Recommended: A. Decided: B, which is what the code does (D1 in section 10).
- **D2. Exit fee in hATOM:** none in M1 (design: "free within the band"; below the band the port mints, so no
  floor), or a fee below `target − band` symmetric to the entry. Recommended: none in M1, the curve has the slot.
- **D3. The mint's imbalance fee on hATOM exits:** passed to the exiter (they get less hATOM, so the vault never
  mints for free; matches the no-cheaper-path rule) or borne by the vault. Recommended: passed to the exiter.
- **D4. Unit of `max`:** hATOM units (independent of the rate, a rail against a faulty port) or base value.
  Recommended: hATOM units. And whether the vault should also bound the rate (e.g. refuse a rate below 1 or a drop
  since the last read): recommended no in M1 (hATOM guarantees a non-decreasing rate).
- **D5. Failing port query:** `PoolInfo` fails (no deposits or exits until fixed; never a wrong share price) or the
  port is skipped (today's adapter behavior, but the share price drops and the vault can be drained cheaply).
  Recommended: fail.
- **D6. Where the port is registered:** in the migration proposal through `RegisterAdapter` + `RegisterPort` messages
  (`MigrateMsg {}` stays empty), or inside `MigrateMsg { port: Option<…> }`. Recommended: messages.
- **D7. hATOM exits when the vault is short of liquid ATOM for `base_needed`:** refused (user exits in ATOM and
  queues, or waits) or partially paid / queued. Recommended: refused.
- **D8. Other deployment calls in port denoms** (`WithdrawForDeployment`, `DepositToAdapter`,
  `WithdrawFromAdapter`, `MoveAdapterFunds` with a denom, and `AvailableForDeposit` made mandatory on every adapter
  deposit), listed for M1 in the design doc: in this task, or a follow-up? They need new message fields or names
  (D1). Recommended: follow-up; this task does valuation, `DepositFromDeployment` and the port's own `Withdraw`.
- **D9. `DepositFromDeployment` of hATOM:** forward to the port at once (Release can use it) or leave in the vault
  (counted, but idle for exits). Recommended: forward.
- **D10. Fee curve defaults** at instantiate (target, band, slope, max entry fee): the design leaves them open; I'd
  put placeholders (target 10%, band 5%, max 5%) since the port is deployed disabled. Need real values before
  enabling.
- **D11. Who may call `Release`:** the vault only (registered depositor) is the plan; confirm the port adapter's
  admins (for `RegisterDepositor`) are the Committee and the Inflow ops multisig like the other adapters.
- **D12. Performance fee:** entry fees raise the share price, so the control center's high-water-mark fee takes its
  cut of them. Fine, or exclude? Recommended: fine (they are holders' gains).

## 10. Decisions (arlai, 2026-12-03), and what the code does

These supersede the recommendations above where they differ.

- **D1:** the new messages (ports, `WithdrawInDenom`, the `InDenom` deployment calls, the reserve adapter) and
  their types are variants of the shared `interface::inflow_vault::{ExecuteMsg, QueryMsg}`, next to the existing
  ones, whose JSON is unchanged (pinned by `vault-cosmoshub/src/testing_msg_json.rs`). The Hub vault's
  `contract::execute` / `contract::query` are the wasm entry points and match every variant (the new ones go to
  `ports.rs` / `reserve.rs`). The Neutron vault, whose deployed code is final, has one arm per entry point that
  returns a "not supported" error for them.
- **D2, D3, D5, D10, D11, D12:** as recommended (no exit fee; the mint's imbalance fee goes to the exiter, since the
  port mints with `base_needed = value - held value` and pays what that mints; a failing port query fails
  `PoolInfo`; placeholder curve; `Release` from the vault only; performance fee applies). D5 changed on
  2026-12-20 for the rate (audit L-2): a failing `Rate` stops only the port's own paths, and `PoolInfo` values the
  port at its last good rate (section 5). D12 no longer applies to entry fees since 2026-12-20: they go to the fee
  recipient as shares and no longer raise the share price.
- **D4:** `max` in hATOM units, applied only to what the port adapter itself holds, and only on user deposits in
  the port denom. Operator moves (`DepositToAdapterInDenom` into the port, `MoveAdapterFunds`) are not capped.
  So `max` limits what users bring in through the port; hATOM the vault holds from deployments (its own balance,
  other `NotTracked` adapters) is not limited by it. This is the intended limit.
- **D6:** port registration by messages (`RegisterPort`, always disabled; `UpdatePort` enables). `MigrateMsg {}`
  unchanged.
- **Reserve adapter (D6 addition, R1/R2):** a Hub-only registry (`RESERVE_ADAPTER`), not a shared
  `DeploymentTracking` mode. Code moved from the submit-deployed-amount guard branch `arlai/sda_guard_cosmos`
  (commits `ae2437b1`, `a13d7cea`): the checks, the generic-path refusal, `MoveReserve` (control center only, never
  updates the deployed amount), the exclusion from the pool value. Set later by the DAO with `SetReserveAdapter
  { adapter_name }` / `ClearReserveAdapter {}` (vault whitelist), once the guarded control center ships. The
  reserve must be `Manual` and `NotTracked` and serve no port: `SetReserveAdapter` refuses a `Tracked` adapter
  (`ReserveAdapterMustBeNotTracked`), which the admins switch first with `SetAdapterDeploymentTracking`, because
  `MoveReserve` never updates the deployed amount and funds deposited while the adapter was `Tracked` would be
  counted twice when they come back. One reserve at a time, as in sda-guard: `SetReserveAdapter` is refused while
  one is set (`ReserveAdapterAlreadyExists`); changing it takes `ClearReserveAdapter` first (arlai, 2026-12-03).
  This migration sets no reserve: the ATOM vault's `reserve-adapter` keeps working as today.
- **D7:** hATOM exits are refused when the vault can't spare `base_needed`; no queue. `MaxWithdrawInDenom { denom }`
  gives the largest exit payable now (for hydro-fe).
- **D8 (in this task):** `DepositFromDeployment` (routes by the funds' denom), `WithdrawForDeploymentInDenom`,
  `DepositToAdapterInDenom`, `WithdrawFromAdapterInDenom` and `MoveAdapterFunds` work with any port denom.
- **D9:** no auto-forward. hATOM landing in the vault (`DepositFromDeployment`, a bank send, `WithdrawFromAdapter`)
  stays there and counts in `PoolInfo` at the port's rate; operators move it with the D8 messages.

**Valued denoms.** The deposit denom (rate 1) and every registered port denom are treated alike: wherever the
vault moves one, its value is `amount x rate` in the deposit denom (then converted to base tokens like the deposit
denom), and the deployed amount moves by that value. `MoveAdapterFunds` of a port denom between adapters with
different tracking types is allowed (each leg adjusts the deployed amount when its adapter is `Tracked`), like the
deposit denom today. Unregistered denoms keep today's rule (same tracking type, no accounting).
For deposits of a port denom into any adapter, the adapter's `AvailableForDeposit` must cover the amount (the
deposit denom paths are unchanged).

**Rate drift.** A port denom in a `Tracked` adapter or deployed outside the vault is in the deployed amount at its
value on the day it moved. hATOM's rate only rises (by the staking yield), so the deployed
amount understates it until the next `SubmitDeployedAmount`, which values it fresh. Same as ATOM deployments
today, whose value also moves between submissions; acceptable. hATOM in the vault and in `NotTracked` adapters (the
port) is valued live.

**Pool value.** For each port: the vault's balance plus the port adapter's bank balance plus every other
`NotTracked` adapter's `DepositorPosition` in the denom (the reserve excluded), times the port's rate (live, else
the last good one: section 5), added to `adapter_deposits_base_tokens`. No port: no extra query, same numbers as
today. Any other failing query in this part fails `PoolInfo` (D5), including a `NotTracked` adapter that errors on
a denom it doesn't hold; the Hub adapters in the repo (basic, skip, cctp, eureka) all answer 0.

**Events.** New actions `deposit_in_denom`, `withdraw_in_denom`, port registry actions, reserve actions. Existing
actions keep their attributes; on a port denom they gain a trailing `denom` attribute (the deposit-denom events are
byte for byte unchanged).

**Tests.** No multi-test harness existed for the Hub vault: a tokenfactory module, the real control center, the
vault, the port adapter and a mock hATOM contract run in `cw-multi-test`.

## 11. The hATOM lock (21-day hold) and the entry guard (2026-12-10)

Without the hold, once hATOM entry is enabled anyone could deposit hATOM (no fee under the band) and exit at
once in liquid ATOM through the normal `Withdraw`: unbonding with no fee and no wait, paid with the vault's liquid
ATOM. The lock (`contracts/inflow/hatom-lock-cosmoshub`) is the only depositor of hATOM; the vault knows nothing
about it beyond the port's `allowed_depositor`.

The hold binds the shares minted by the entry, not the depositor: a holder that already had shares can still
withdraw them in ATOM at once while the shares of its new entry are held (audit I-1). What the hold guarantees is
that the value entered stays in the vault for the hold period.

**Vault guard.** `UpdatePort` refuses `entry_enabled = true` while `allowed_depositor` is empty
(`PortEntryWithoutDepositor`), for every port. `RegisterPort` always registers disabled, so it needs no check.
Exits alone (`exit_enabled` with entry disabled) need no depositor.

**Trust.** The hold depends on `allowed_depositor` being the lock. A whitelisted vault admin can change it with
`UpdatePort` (to another address, or to none with entry disabled), which removes the hold for new entries.

**Lock.**
- **Config** (fixed at instantiate, no admin messages; only a wasm migration changes it): the vault, the port denom
  and `hold_seconds` (21 days at deployment; the contract has no 21-day constant). The deposit denom and the shares
  denom are read from the vault's `Config`; instantiate fails if the vault has no port for the denom.
- **Entry** (`Deposit {}`, hATOM attached): the lock calls the vault's `Deposit { on_behalf_of: lock }` with the
  hATOM and, in the reply, records one entry `{ shares, release = now + hold_seconds }` for the sender, with the
  shares minted (the lock's shares balance after the deposit minus before). Entries are always the sender's (no
  `on_behalf_of`), so nobody can add entries to someone else's lock. At most 100 open entries per owner (held or
  matured, until exited or claimed); a deposit above that is refused.
- **Order.** Entry ids grow with time and every entry has the same hold, so an owner's entries in id order are
  oldest first and their matured entries are a prefix. Every exit takes entries oldest first; a partial exit leaves
  the last entry it touches with the rest of its shares and its release time.
- **Exit in hATOM** (`Withdraw { shares, denom: hATOM }`): over any entries, held or matured. The lock sends the
  shares with the vault's `WithdrawInDenom { denom, on_behalf_of: owner }`; the vault pays the hATOM to the owner.
- **Exit in ATOM** (`Withdraw { shares, denom: ATOM }`): over matured entries only; refused above the matured
  shares. The lock sends the shares with the vault's `Withdraw { on_behalf_of: owner }`. When the vault lacks
  liquidity it queues the withdrawal like any other, as the owner's.
- **Claim** (`Claim { shares }`): matured shares to the owner's wallet; all matured shares when `shares` is not
  given.
- If the vault refuses (paused, exits disabled, not enough ATOM for `base_needed`), the whole exit fails and the
  entries are unchanged.
- Shares or hATOM sent to the lock without `Deposit` are not counted in any entry and can't be recovered.
- **Queries:** `Config {}`; `Position { owner }`: the owner's shares in the lock (lock shares, held shares,
  matured shares) and the held entries with their release times; `Entries { owner, start_after, limit }`, oldest first. Share values come from the vault (`SharesEquivalentValue`).
- **Events:** `lock_deposit` (owner, entry id, denom, amount, shares, release), `lock_withdraw` (owner, denom,
  shares, entry ids), `lock_claim` (owner, shares, entry ids).
- Not in M1: `ReleaseMatured`, pause, loyalty (M3).

**Deployment** (ATOM vault, after section 7's steps): instantiate the lock (vault, hATOM denom, 21 days; migration
admin as for the other Inflow contracts), then `UpdatePort { allowed_depositor: <lock>, entry_enabled: true, ... }`.
That `UpdatePort` must set a real `max`: the port adapter's `AvailableForDeposit` is unlimited for hATOM, so `max`
is the only limit on entries.

**Choices made in the code, to confirm** (the design leaves them open; asked 2026-12-10, no answer yet): no admin;
`hold_seconds` as an instantiate parameter; the 100-entry cap; entries always the sender's; amounts in shares; ATOM
exits that the vault queues are left to the vault's queue; no recovery of funds sent outside `Deposit`; the queries
and events above.

**Tests.** The multi-test harness (section 8) is the `multitest` module of `vault-cosmoshub`, behind the
`multitest` feature, so the lock's tests reuse it: an entry through the lock, a direct hATOM deposit refused, an
exit in hATOM during the hold, an ATOM exit during the hold refused, an ATOM exit and a `Claim` after the hold, an
ATOM exit queued for the owner, several entries consumed oldest first, an exit the vault refuses; the guard is
tested in the vault crate.
