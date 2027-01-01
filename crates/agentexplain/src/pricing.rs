//! Anthropic's published prices, built into the program, and what a response
//! would have cost at them.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::session::{Cost, LogUsage, Response, Totals};

const ANTHROPIC: &str = include_str!("../prices/anthropic.json");

#[derive(Deserialize)]
pub struct PriceList {
    pub provider: String,
    pub source: String,
    pub checked_on: String,
    models: BTreeMap<String, ModelPrices>,
    fast_mode: FastMode,
    us_inference: UsInference,
    web_search: WebSearch,
}

/// US dollars per million tokens.
#[derive(Clone, Copy, Deserialize)]
struct Prices {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write_5m: f64,
    cache_write_1h: f64,
}

#[derive(Deserialize)]
struct ModelPrices {
    #[serde(flatten)]
    standard: Prices,
    /// Higher prices for every token of a request whose prompt is large.
    long_prompt: Option<LongPrompt>,
    /// Older names for the same model, such as ones ending in a date.
    #[serde(default)]
    also_named: Vec<String>,
}

#[derive(Deserialize)]
struct LongPrompt {
    over_input_tokens: u64,
    #[serde(flatten)]
    prices: Prices,
}

#[derive(Deserialize)]
struct FastMode {
    models: BTreeMap<String, FastPrices>,
}

#[derive(Deserialize)]
struct FastPrices {
    input: f64,
    output: f64,
}

#[derive(Deserialize)]
struct UsInference {
    multiplier: f64,
}

#[derive(Deserialize)]
struct WebSearch {
    dollars_per_1000_searches: f64,
}

/// The price list built into the program.
pub fn anthropic() -> Result<PriceList, serde_json::Error> {
    serde_json::from_str(ANTHROPIC)
}

/// Adds up these responses in groups, such as by model or by prompt. `group`
/// says which group a response is in, like `GROUP BY` in SQL.
pub fn totals_by<'a, Group: Ord>(
    responses: impl IntoIterator<Item = &'a Response>,
    group: impl Fn(&'a Response) -> Group,
) -> BTreeMap<Group, Totals> {
    let mut groups: BTreeMap<Group, Totals> = BTreeMap::new();
    for response in responses {
        let total = groups.entry(group(response)).or_default();
        total.responses += 1;
        total.tokens.add(&response.tokens);
        match response.cost.as_ref().and_then(|cost| cost.dollars) {
            Some(dollars) => total.dollars += dollars,
            None => total.unpriced += 1,
        }
        match response.milliseconds() {
            Some(milliseconds) => total.milliseconds += milliseconds,
            None => total.untimed += 1,
        }
    }
    groups
}

impl PriceList {
    /// Works out the cost of each response that doesn't have one. A cost that was
    /// saved before is kept, so it doesn't change when prices do.
    pub fn price(&self, log: &mut LogUsage) {
        for response in log.responses.values_mut() {
            let is_known = response
                .cost
                .as_ref()
                .is_some_and(|cost| cost.dollars.is_some());
            if !is_known {
                response.cost = Some(Cost {
                    dollars: self.dollars(response),
                    prices_checked_on: self.checked_on.clone(),
                });
            }
        }
    }

    /// What one response would have cost at API rates. None if there is no price
    /// for its model, or for its model in fast mode.
    fn dollars(&self, response: &Response) -> Option<f64> {
        let (name, model) = self.find(&response.model)?;
        let tokens = &response.tokens;
        let mut prices = match &model.long_prompt {
            Some(long) if tokens.prompt() > long.over_input_tokens => long.prices,
            _ => model.standard,
        };
        if response.is_fast_mode {
            prices = prices.in_fast_mode(self.fast_mode.models.get(name)?);
        }
        let mut dollars = (tokens.input as f64 * prices.input
            + tokens.output as f64 * prices.output
            + tokens.cache_read as f64 * prices.cache_read
            + tokens.cache_write_5m as f64 * prices.cache_write_5m
            + tokens.cache_write_1h as f64 * prices.cache_write_1h)
            / 1_000_000.0;
        // It applies to tokens only, not to searches.
        if response.is_us_only {
            dollars *= self.us_inference.multiplier;
        }
        dollars +=
            response.web_searches as f64 * self.web_search.dollars_per_1000_searches / 1000.0;
        Some(dollars)
    }

    fn find(&self, model: &str) -> Option<(&str, &ModelPrices)> {
        self.models
            .iter()
            .find(|(name, prices)| *name == model || prices.also_named.iter().any(|n| n == model))
            .map(|(name, prices)| (name.as_str(), prices))
    }
}

impl Prices {
    /// Cache prices keep the same proportion to the input price.
    fn in_fast_mode(self, fast: &FastPrices) -> Prices {
        let scale = fast.input / self.input;
        Prices {
            input: fast.input,
            output: fast.output,
            cache_read: self.cache_read * scale,
            cache_write_5m: self.cache_write_5m * scale,
            cache_write_1h: self.cache_write_1h * scale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Tokens;

    fn a_million_of_each(model: &str) -> Response {
        Response {
            model: model.to_string(),
            tokens: Tokens {
                input: 1_000_000,
                output: 1_000_000,
                cache_read: 1_000_000,
                cache_write_5m: 1_000_000,
                cache_write_1h: 1_000_000,
            },
            is_fast_mode: false,
            is_us_only: false,
            web_searches: 0,
            requested_at: None,
            ended_at: None,
            prompt: None,
            agent_version: None,
            cost: None,
        }
    }

    /// Each expected price was worked out by hand from the published list.
    #[test]
    fn responses_are_priced_as_published() {
        let prices = anthropic().unwrap();
        let check = |response: &Response, expected: f64| {
            let dollars = prices.dollars(response).unwrap();
            assert!(
                (dollars - expected).abs() < 1e-9,
                "{dollars}, not {expected}"
            );
        };

        let standard = a_million_of_each("claude-opus-5-6");
        check(&standard, 4.0 + 20.0 + 0.2 + 5.0 + 8.0);

        // Twice the price, for the cache too.
        let fast = Response {
            is_fast_mode: true,
            ..a_million_of_each("claude-opus-5-6")
        };
        check(&fast, 8.0 + 40.0 + 0.4 + 10.0 + 16.0);

        // 10% more for the tokens, but not for the searches at 1 cent each.
        let us_only = Response {
            is_us_only: true,
            web_searches: 3,
            ..a_million_of_each("claude-opus-5-6")
        };
        check(&us_only, 37.2 * 1.1 + 0.03);

        // A long prompt costs more on the first. The second uses a dated name.
        check(
            &a_million_of_each("claude-haiku-5-5"),
            0.5 + 2.5 + 0.05 + 0.625 + 1.0,
        );
        check(
            &a_million_of_each("claude-haiku-4-5-20251001"),
            1.0 + 5.0 + 0.1 + 1.25 + 2.0,
        );

        // A model we have no price for is counted, and never treated as free.
        let unknown = a_million_of_each("claude-not-priced");
        let mut log = LogUsage::default();
        log.responses.insert("a".to_string(), unknown);
        log.responses.insert("b".to_string(), standard);
        prices.price(&mut log);
        let costs = totals_by(log.responses.values(), |response| response.model.as_str());
        assert_eq!(costs["claude-not-priced"].unpriced, 1);
        assert_eq!(costs["claude-opus-5-6"].unpriced, 0);
    }
}
