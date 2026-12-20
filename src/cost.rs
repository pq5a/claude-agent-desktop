//! Cost estimates from token usage and the price table in `config.yaml`.

use crate::api::Usage;
use crate::config::Price;

/// Estimated USD cost of one request. Returns 0 when the model has no price entry.
pub fn cost_usd(price: Option<Price>, usage: &Usage) -> f64 {
    let Some(p) = price else { return 0.0 };
    let per_million = 1_000_000.0;
    usage.input_tokens as f64 * p.input / per_million
        + usage.output_tokens as f64 * p.output / per_million
        + usage.cache_creation_input_tokens as f64 * p.cache_write / per_million
        + usage.cache_read_input_tokens as f64 * p.cache_read / per_million
}

pub fn format_usd(amount: f64) -> String {
    if amount.abs() < 0.01 {
        format!("${amount:.4}")
    } else {
        format!("${amount:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_cost_per_million_tokens() {
        let price = Price {
            input: 3.0,
            output: 15.0,
            cache_write: 3.75,
            cache_read: 0.3,
        };
        let usage = Usage {
            input_tokens: 1_000_000,
            output_tokens: 100_000,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 1_000_000,
        };
        let cost = cost_usd(Some(price), &usage);
        assert!((cost - (3.0 + 1.5 + 0.3)).abs() < 1e-9);
        assert_eq!(cost_usd(None, &usage), 0.0);
    }
}
