//! The port's entry fee curve.
//!
//! `s` is the value of the port denom the vault holds, as a share of `reference`, a value set by
//! the admins (not the vault's pool value: an entrant could move that within its transaction
//! with an ATOM deposit and withdrawal). The marginal fee is 0 up to `target + band`, then rises
//! linearly with `slope` (fee per unit of share) up to `max_fee`. An entry pays the marginal fee
//! integrated over the value it adds (see `entry_fee`), so the fee doesn't depend on how the
//! entry is split.

use cosmwasm_schema::cw_serde;
use cosmwasm_std::{Decimal, StdError, StdResult, Uint128, Uint256};

/// Limits on the operator's updates of the curve's `reference`, set by the admins.
#[cw_serde]
pub struct ReferenceLimits {
    /// Largest relative change of `reference` in one operator update, up or down: the new value
    /// is within `current × (1 − max_step)` and `current × (1 + max_step)`, inclusive.
    /// Strictly between 0 and 1.
    pub max_step: Decimal,
    /// Seconds that must pass between two operator updates of `reference`.
    pub min_interval_seconds: u64,
}

impl ReferenceLimits {
    pub fn validate(&self) -> StdResult<()> {
        if self.max_step.is_zero() || self.max_step >= Decimal::one() {
            return Err(StdError::generic_err(
                "max_step must be strictly between 0 and 1",
            ));
        }
        Ok(())
    }

    /// The smallest and the largest `reference` an operator update may set from `current`: the
    /// integers within `current × (1 − max_step)` and `current × (1 + max_step)`, so the lower
    /// bound is rounded up and the upper bound down.
    pub fn bounds(&self, current: Uint128) -> (Uint128, Uint128) {
        let min = current.mul_ceil(Decimal::one() - self.max_step);
        let max = current
            .checked_mul_floor(Decimal::one() + self.max_step)
            .unwrap_or(Uint128::MAX);
        (min, max)
    }
}

#[cw_serde]
pub struct FeeCurve {
    /// Value the hATOM held is measured against, in the base denom (the vault's deposit denom),
    /// like the values the fee is computed on. `target` and `band` are fractions of it.
    pub reference: Uint128,
    /// Target share of `reference` held in the port denom.
    pub target: Decimal,
    /// Free band above the target.
    pub band: Decimal,
    /// Marginal fee per unit of share above `target + band` (e.g. 0.5: 5% fee at 10 points over).
    pub slope: Decimal,
    /// Cap on the marginal entry fee.
    pub max_fee: Decimal,
}

impl FeeCurve {
    pub fn validate(&self) -> StdResult<()> {
        if self.reference.is_zero() {
            return Err(StdError::generic_err("reference must be positive"));
        }
        if self.target + self.band > Decimal::one() {
            return Err(StdError::generic_err("target + band must be at most 1"));
        }
        if self.max_fee >= Decimal::one() {
            return Err(StdError::generic_err("max_fee must be below 1"));
        }
        Ok(())
    }

    fn free_up_to(&self) -> Decimal {
        self.target + self.band
    }

    /// Marginal fee at share `s` (of `reference`).
    pub fn marginal(&self, s: Decimal) -> Decimal {
        let free = self.free_up_to();
        if s <= free {
            return Decimal::zero();
        }
        (self.slope * (s - free)).min(self.max_fee)
    }

    /// Entry fee, in the base denom, for an entry worth `entry_value` when the vault holds
    /// `held_value` of the port denom (before the entry). Rounded up.
    ///
    /// The fee is the integral of the marginal fee over the value entering: after `x` of it, the
    /// share is `s(x) = (held + x) / reference`. `s` is linear in `x`, so the integral is exact:
    /// 0 up to the free value, a linear ramp, then `max_fee` per unit. Splitting an entry into
    /// parts pays the same, up to rounding (at most two units per part).
    pub fn entry_fee(&self, entry_value: Uint128, held_value: Uint128) -> StdResult<Uint128> {
        if entry_value.is_zero() || self.slope.is_zero() || self.max_fee.is_zero() {
            return Ok(Uint128::zero());
        }
        let reference = self.reference;
        if reference.is_zero() {
            return Err(StdError::generic_err("reference must be positive"));
        }

        // Held value where the ramp starts, and the length of the ramp (value from the start of
        // the ramp to the cap: `max_fee / slope` of the reference; unbounded if that overflows).
        let free_value = reference.mul_floor(self.free_up_to());
        let ramp_length = self
            .max_fee
            .checked_div(self.slope)
            .ok()
            .and_then(|ratio| reference.checked_mul_floor(ratio).ok())
            .unwrap_or(Uint128::MAX);
        let cap_value = free_value.saturating_add(ramp_length);

        let start = held_value;
        let end = held_value.checked_add(entry_value)?;

        // Ramp: marginal fee `slope × (v - free_value) / reference` at held value `v`.
        let ramp_from = start.max(free_value);
        let ramp_to = end.min(cap_value);
        let ramp_fee = if ramp_to > ramp_from {
            let a = Uint256::from(ramp_from - free_value);
            let b = Uint256::from(ramp_to - free_value);
            // slope × (b² - a²) / (2 × reference), with slope as atomics over 10^18.
            let numerator = (b - a)
                .checked_mul(b + a)?
                .checked_mul(Uint256::from(self.slope.atomics()))?;
            let denominator = Uint256::from(reference)
                .checked_mul(Uint256::from(2u8))?
                .checked_mul(Uint256::from(Decimal::one().atomics()))?;
            let fee = numerator
                .checked_add(denominator - Uint256::one())?
                .checked_div(denominator)?;
            Uint128::try_from(fee)?
        } else {
            Uint128::zero()
        };

        // Capped part: `max_fee` per unit of value.
        let capped_from = start.max(cap_value);
        let capped_fee = if end > capped_from {
            (end - capped_from).mul_ceil(self.max_fee)
        } else {
            Uint128::zero()
        };

        Ok(ramp_fee.checked_add(capped_fee)?)
    }
}
