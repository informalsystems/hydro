//! The port's entry fee curve.
//!
//! `s` is the port denom's share of the vault's value. The marginal fee is 0 up to
//! `target + band`, then rises linearly with `slope` (fee per unit of share) up to `max_fee`.
//! An entry pays the marginal fee integrated over the value it adds (see `entry_fee`), so the
//! fee doesn't depend on how the entry is split.

use cosmwasm_schema::cw_serde;
use cosmwasm_std::{Decimal, StdError, StdResult, Uint128};

#[cw_serde]
pub struct FeeCurve {
    /// Target share of the vault's value held in the port denom.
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

    /// Marginal fee at share `s`.
    pub fn marginal(&self, s: Decimal) -> Decimal {
        let free = self.free_up_to();
        if s <= free {
            return Decimal::zero();
        }
        (self.slope * (s - free)).min(self.max_fee)
    }

    /// Entry fee, in the deposit denom, for an entry worth `entry_value` when the vault holds
    /// `held_value` of the port denom out of `pool_value` (both before the entry). Rounded up.
    ///
    /// The fee is the integral of the marginal fee over the value entering: after `x` of it,
    /// the share is `s(x) = (held + x) / (pool + x)`. Exact on the free and capped parts; on the
    /// ramp between them, composite Simpson's rule (the integrand is smooth there), so splitting
    /// an entry into parts pays the same, up to rounding.
    pub fn entry_fee(
        &self,
        entry_value: Uint128,
        held_value: Uint128,
        pool_value: Uint128,
    ) -> StdResult<Uint128> {
        let free = self.free_up_to();
        if entry_value.is_zero() || self.slope.is_zero() || self.max_fee.is_zero() {
            return Ok(Uint128::zero());
        }
        let held = held_value.min(pool_value);

        // Share after `x` entered.
        let share = |x: Uint128| -> StdResult<Decimal> {
            let total = pool_value.checked_add(x)?;
            if total.is_zero() {
                return Ok(Decimal::zero());
            }
            Decimal::checked_from_ratio(held.checked_add(x)?, total)
                .map_err(|e| StdError::generic_err(e.to_string()))
        };
        // Value entered when the share reaches `s`, within [0, entry_value].
        let value_at = |s: Decimal| -> StdResult<Uint128> {
            if s >= Decimal::one() {
                return Ok(entry_value);
            }
            let target = pool_value.mul_ceil(s);
            if target <= held {
                return Ok(Uint128::zero());
            }
            let x = (target - held)
                .checked_div_ceil(Decimal::one() - s)
                .map_err(|e| StdError::generic_err(e.to_string()))?;
            Ok(x.min(entry_value))
        };

        let ramp_start = value_at(free)?;
        let knee = free + self.max_fee / self.slope;
        let ramp_end = value_at(knee)?.max(ramp_start);

        let ramp_fee = if ramp_end > ramp_start {
            Uint128::one().mul_ceil(self.simpson(&share, ramp_start, ramp_end)?)
        } else {
            Uint128::zero()
        };
        let capped_fee = (entry_value - ramp_end).mul_ceil(self.max_fee);
        Ok(ramp_fee.checked_add(capped_fee)?)
    }

    /// Composite Simpson's rule for the marginal fee over the value range [a, b].
    fn simpson(
        &self,
        share: &dyn Fn(Uint128) -> StdResult<Decimal>,
        a: Uint128,
        b: Uint128,
    ) -> StdResult<Decimal> {
        const PANELS: u128 = 8; // even
        let len = b - a;
        let point = |i: u128| -> StdResult<Decimal> {
            // a + len * i / PANELS, rounded down; the error is below one unit per point.
            let x = a + len.multiply_ratio(i, PANELS);
            Ok(self.marginal(share(x)?))
        };
        let mut sum = point(0)? + point(PANELS)?;
        for i in 1..PANELS {
            let weight = if i % 2 == 1 { 4u128 } else { 2u128 };
            sum += point(i)? * Decimal::from_ratio(weight, 1u128);
        }
        Ok(sum * Decimal::from_ratio(len, 3 * PANELS))
    }
}
