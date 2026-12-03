//! The port's entry fee curve.
//!
//! `s` is the port denom's share of the vault's value. The marginal fee is 0 up to
//! `target + band`, then rises linearly with `slope` (fee per unit of share) up to `max_fee`.
//! An entry moving the share from `s0` to `s1` pays the average of the marginal fee over
//! `[s0, s1]`, so the fee doesn't depend on how the entry is split (up to rounding and the
//! small curvature of `s` as the pool grows with the entry).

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

    /// Integral of the marginal fee from 0 to `s`.
    fn integral(&self, s: Decimal) -> Decimal {
        let free = self.free_up_to();
        if s <= free || self.slope.is_zero() || self.max_fee.is_zero() {
            return Decimal::zero();
        }
        // Where the marginal fee reaches the cap.
        let knee = free + self.max_fee / self.slope;
        if s <= knee {
            let over = s - free;
            self.slope * over * over * Decimal::percent(50)
        } else {
            let ramp = self.max_fee * (knee - free) * Decimal::percent(50);
            ramp + self.max_fee * (s - knee)
        }
    }

    /// Average marginal fee over `[s0, s1]` (`s1 >= s0`).
    pub fn average(&self, s0: Decimal, s1: Decimal) -> Decimal {
        if s1 <= s0 {
            return self.marginal(s0);
        }
        // Below 1e-9 the difference of integrals loses precision (Decimal has 18 decimals);
        // the marginal fee is linear there, so its value at the midpoint is the average.
        if s1 - s0 < Decimal::from_atomics(1u128, 9).unwrap() {
            return self.marginal((s0 + s1) * Decimal::percent(50));
        }
        (self.integral(s1) - self.integral(s0)) / (s1 - s0)
    }

    /// Entry fee, in the deposit denom, for an entry worth `entry_value` when the vault holds
    /// `held_value` of the port denom out of `pool_value` (both before the entry). Rounded up.
    pub fn entry_fee(
        &self,
        entry_value: Uint128,
        held_value: Uint128,
        pool_value: Uint128,
    ) -> StdResult<Uint128> {
        if entry_value.is_zero() {
            return Ok(Uint128::zero());
        }
        let s0 = if pool_value.is_zero() {
            Decimal::zero()
        } else {
            Decimal::checked_from_ratio(held_value.min(pool_value), pool_value)
                .map_err(|e| StdError::generic_err(e.to_string()))?
        };
        let held_after = held_value.checked_add(entry_value)?;
        let pool_after = pool_value.checked_add(entry_value)?;
        let s1 = Decimal::checked_from_ratio(held_after.min(pool_after), pool_after)
            .map_err(|e| StdError::generic_err(e.to_string()))?;

        let rate = self.average(s0, s1);
        Ok(entry_value.mul_ceil(rate))
    }
}
