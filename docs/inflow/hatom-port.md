# Inflow Hub vault: ports, and the hATOM port adapter (M1)

Status: design note, before code. Scope: `contracts/inflow/vault-cosmoshub` and a new port adapter under
`contracts/inflow`. Out of scope: the lock (21-day hold), the gate (M2), loyalty (M3), the Neutron `vault` crate.
Source of the design: `migration-notes/projects/hatom-liquid-gate/design-multi-denom-2026-11-25.md` (M1, "Ports",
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

Options:
- **A. Hub-only messages (recommended).** `vault-cosmoshub/src/msg.rs` defines
  `#[serde(untagged)] enum ExecuteMsg { Base(interface ExecuteMsg), Port(PortExecuteMsg) }` and the same for
  `QueryMsg`. The existing JSON of every message is unchanged (parsed by `Base`); new messages are new names. The
  Neutron crate and the proxy are untouched. Cost: `Withdraw` keeps no `denom` field, so the exit in a port denom
  is a new message, `WithdrawInDenom { denom, on_behalf_of }`; the schema becomes an `anyOf` (ts-codegen to check).
- **B. Shared interface, as the design doc wrote it** (`Withdraw { on_behalf_of, denom: Option }`, new variants):
  needs a few `Unauthorized` arms and `{ on_behalf_of, .. }` patterns in the Neutron crate and a proxy constructor
  change. Excluded by this task's rule, so only if you lift it.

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
| `QuoteEntry { amount, held, pool_value }` | `{ value, fee }`: base value credited after the entry fee |
| `QuoteExit { value, held, pool_value }` | `{ amount, fee, base_needed }`: denom paid for `value`, and the base tokens the port needs sent along |
| `Release { amount, recipient }` (execute, vault only) | pays `amount` of the denom to `recipient`, using the base tokens attached |

`held` is the vault's whole holding of the denom before the operation (vault balance + adapters), `pool_value` the
control center's total pool value. The vault passes them so the curve is a pure function of its inputs and the
vault's own hATOM counts in the band. The design doc's separate `Position {}` is dropped: the vault values
`DepositorPosition { denom }` with the same `Rate`, so one rate is used for quotes and valuation.

## 4. Routing (vault)

**Deposit** (`Deposit { on_behalf_of }`, unchanged message), by the single coin's denom:
- `deposit_denom`: today's path, byte for byte.
- a port denom: refuse if paused, `!entry_enabled`, or `allowed_depositor` is set and `info.sender` differs (the
  sender, not `on_behalf_of`). Deposit cap check as today (the pool value already includes the coin, valued at the
  rate, see section 5). `QuoteEntry` gives `value`; shares = `value × supply / (pool_value − gross)`, with `gross =
  amount × rate` (the fee stays with holders). Refuse if `held + amount > max`. Forward the coin to the port
  adapter with `Deposit {}` after checking its `AvailableForDeposit`. Mint shares to the recipient.
- any other denom: refused ("no port for denom").

**Withdraw in a port denom** (`WithdrawInDenom { denom, on_behalf_of }`, shares attached): refuse if paused or
`!exit_enabled`. `value` = shares value (as `Withdraw`). `QuoteExit` gives `amount` and `base_needed`; refuse if
`base_needed` > `get_balance_available_for_pending_withdrawals` (the instant-exit rule). Send `Release { amount,
recipient }` with `base_needed` ATOM, burn the shares. All or nothing, never queued (see D7).

**Deployment path:** `DepositFromDeployment` accepts a registered port denom: lowers the deployed amount by
`amount × rate` and forwards the coin to the port adapter (D9). Other deployment calls: see D8.

## 5. Valuation (vault `PoolInfo`)

For each registered port (enabled or not): `units = vault balance of the denom + Σ DepositorPosition { denom }
over NotTracked adapters`; `value = units × Rate`, rounded down, added to `adapter_deposits_base_tokens`. Response
fields unchanged, so the control center needs no change. With no port registered the code path and the numbers are
exactly today's. A port whose `Rate` or position query fails makes `PoolInfo` fail (D5).

## 6. hATOM port adapter (`contracts/inflow/hatom-port-adapter-cosmoshub`)

Built on `basic-adapter-cosmoshub` (admins, registered depositors, `standard_action` / `standard_query`), plus:

- **Config:** `hatom_contract`, `hatom_denom`, `base_denom` (read from the hATOM `Config` at instantiate, so no
  constants are duplicated), the fee curve `{ target_bps, band_bps, slope, max_entry_fee_bps }`. The hATOM query
  and response types (`Rate`, `RateResponse`, `SimulateMintNative`, `MintFromNative`) move from
  `h-token-info-provider/src/query.rs` into `packages/interface` and are shared by both contracts.
- **Rate:** the live hATOM `rate {}` (`exchange_rate`, `Decimal256` to `Decimal`). Not the h-token info provider's
  `RatioToBaseToken`, which is frozen per Hydro round. hATOM's rate never decreases and its rewards are released over
  at least 3.5 hours, so a live read can't be front-run around a compound.
- **Fee curve** (shares of the pool value, `s = held × rate / pool_value`): entry fee 0 while the share after the
  entry is at most `target + band`; above it the marginal fee rises linearly, `slope × (s − target − band)`, capped at
  `max_entry_fee_bps`, and the fee charged is the exact integral over the entry (splitting an entry gains nothing).
  Exit fee: see D2.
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
  Neutron crate). Recommended: A.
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
