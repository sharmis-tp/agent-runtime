//! Prices and money.

use crate::Usage;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

/// An amount in billionths of a US dollar. Integers keep sums exact, so a
/// replay reproduces costs to the last digit.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Cost(pub u64);

impl Cost {
    /// Converts from dollars, rounding to the nearest billionth.
    pub fn from_usd(usd: f64) -> Self {
        Self((usd * 1e9).round() as u64)
    }
    /// Converts to dollars, for display.
    pub fn as_usd(self) -> f64 {
        self.0 as f64 / 1e9
    }
}

impl std::ops::Add for Cost {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self(self.0.saturating_add(o.0))
    }
}

impl std::iter::Sum for Cost {
    fn sum<I: Iterator<Item = Self>>(it: I) -> Self {
        it.fold(Self(0), |a, b| a + b)
    }
}

impl fmt::Display for Cost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${:.6}", self.as_usd())
    }
}

/// What a model charges, in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    /// Uncached input.
    pub input: f64,
    /// Output.
    pub output: f64,
    /// Cache reads.
    pub cache_read: f64,
    /// Cache writes.
    pub cache_write: f64,
}

impl Price {
    /// The cost of `usage` at this price.
    pub fn of(&self, u: &Usage) -> Cost {
        // $1 per million tokens is 1000 billionths per token.
        let at = |tokens: u64, usd: f64| tokens.saturating_mul((usd * 1000.0).round() as u64);
        Cost(at(u.input, self.input))
            + Cost(at(u.output, self.output))
            + Cost(at(u.cache_read, self.cache_read))
            + Cost(at(u.cache_write, self.cache_write))
    }
}

/// Prices by model id.
#[derive(Debug, Clone, Default)]
pub struct Prices(BTreeMap<String, Price>);

impl Prices {
    /// No prices at all.
    pub fn none() -> Self {
        Self::default()
    }

    /// Claude list prices on Anthropic's own API as of December 2026, with
    /// five-minute cache writes. Prices change: check them before relying on
    /// a budget.
    pub fn claude() -> Self {
        let price = |input, output, cache_read, cache_write| Price {
            input,
            output,
            cache_read,
            cache_write,
        };
        Self::none()
            .with("claude-opus-5-6", price(4.0, 20.0, 0.2, 5.0))
            .with("claude-sonnet-5-6", price(2.0, 10.0, 0.1, 2.5))
    }

    /// Adds or replaces one model's price.
    pub fn with(mut self, model: impl Into<String>, price: Price) -> Self {
        self.0.insert(model.into(), price);
        self
    }

    /// Looks up a model.
    pub fn get(&self, model: &str) -> Option<&Price> {
        self.0.get(model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_token_has_its_own_rate() {
        let u = Usage {
            input: 1_000_000,
            output: 100_000,
            cache_read: 1_000_000,
            cache_write: 200_000,
        };
        let prices = Prices::claude();
        let cost = prices.get("claude-opus-5-6").unwrap().of(&u);
        assert_eq!(cost, Cost::from_usd(4.0 + 2.0 + 0.2 + 1.0));
        assert_eq!(cost.to_string(), "$7.200000");
    }
}
