//! Currency conversion: `100 usd in krw`, `50 euros to won`.
//!
//! Rates are the European Central Bank's reference rates from
//! frankfurter.dev (free, no key, no account; nothing about the user is
//! sent). They are fetched only when a currency query is typed, at most every
//! 12 hours, and cached in ~/Library/Caches/charlotte/rates.json. Offline
//! with no cache, there is no answer. Runs off the main thread with the other
//! late results.

use crate::source::{Action, Icon, Item, Tier};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

const URL: &str = "https://api.frankfurter.dev/v1/latest?from=EUR";
const MAX_AGE_SECS: u64 = 12 * 3600;

#[derive(Serialize, Deserialize)]
struct Rates {
    /// The ECB's date for these rates.
    date: String,
    /// When they were fetched (Unix seconds).
    fetched: u64,
    /// Units per 1 EUR.
    rates: HashMap<String, f64>,
}

fn cache_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join("Library/Caches/charlotte/rates.json")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A currency code from a code or a common name.
pub fn code(word: &str) -> Option<&'static str> {
    Some(match word.trim().to_lowercase().trim_end_matches('s') {
        "usd" | "dollar" | "$" => "USD",
        "krw" | "won" | "원" => "KRW",
        "eur" | "euro" | "€" => "EUR",
        "jpy" | "yen" | "엔" => "JPY",
        "gbp" | "pound sterling" | "£" => "GBP",
        "cny" | "yuan" | "rmb" | "위안" => "CNY",
        "aud" => "AUD",
        "cad" => "CAD",
        "chf" | "franc" => "CHF",
        "hkd" => "HKD",
        "sgd" => "SGD",
        "twd" => "TWD",
        "inr" | "rupee" => "INR",
        "thb" | "baht" => "THB",
        "sek" => "SEK",
        "nok" => "NOK",
        "dkk" => "DKK",
        "nzd" => "NZD",
        "mxn" => "MXN",
        "brl" | "real" => "BRL",
        "pln" => "PLN",
        "czk" => "CZK",
        "huf" => "HUF",
        "ils" => "ILS",
        "idr" => "IDR",
        "myr" => "MYR",
        "php" => "PHP",
        "zar" => "ZAR",
        "try" | "lira" => "TRY",
        "isk" => "ISK",
        "ron" => "RON",
        _ => return None,
    })
}

/// `<amount> <currency> in|to <currency>`, as codes.
pub fn parse(query: &str) -> Option<(f64, &'static str, &'static str)> {
    let (amount, from, to) = crate::calc::parse_conversion(query)?;
    Some((amount, code(&from)?, code(&to)?))
}

fn load_cache() -> Option<Rates> {
    serde_json::from_slice(&std::fs::read(cache_path()).ok()?).ok()
}

/// Cached rates, fetched when missing or older than 12 hours (blocking).
fn rates() -> Option<Rates> {
    let cached = load_cache();
    if cached.as_ref().is_some_and(|r| now().saturating_sub(r.fetched) < MAX_AGE_SECS) {
        return cached;
    }
    match fetch() {
        Some(fresh) => {
            let path = cache_path();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(bytes) = serde_json::to_vec(&fresh) {
                let _ = std::fs::write(&path, bytes);
            }
            Some(fresh)
        }
        // Offline: older rates are better than none.
        None => cached,
    }
}

fn fetch() -> Option<Rates> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(4))).build().into();
    let body: serde_json::Value = agent.get(URL).call().ok()?.body_mut().read_json().ok()?;
    let mut rates: HashMap<String, f64> =
        body["rates"].as_object()?.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect();
    rates.insert("EUR".into(), 1.0);
    crate::log!("currency: fetched ECB rates of {}", body["date"].as_str().unwrap_or("?"));
    Some(Rates { date: body["date"].as_str()?.to_string(), fetched: now(), rates })
}

/// Convert with given rates (units per EUR).
fn convert_with(amount: f64, from: &str, to: &str, rates: &HashMap<String, f64>) -> Option<f64> {
    Some(amount / rates.get(from)? * rates.get(to)?)
}

/// The answer for a currency query (blocking; off the main thread).
pub fn lookup(query: &str) -> Option<Item> {
    let (amount, from, to) = parse(query)?;
    let rates = rates()?;
    let value = convert_with(amount, from, to, &rates.rates)?;
    let shown = if value.abs() >= 100.0 { format!("{:.0}", value) } else { format!("{:.2}", value) };
    let shown = crate::calc::format_sig(shown.parse().unwrap_or(value), 12);
    Some(Item {
        title: format!("{shown} {to}"),
        subtitle: format!("{} {from} · ECB rate of {} · ↩ copies", crate::calc::format_number(amount), rates.date),
        score: 0,
        action: Action::Copy(shown.replace(',', "")),
        icon: Some(Icon::Symbol("banknote".into())),
        tier: Tier::Answer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_currency_queries() {
        assert_eq!(parse("100 usd in krw"), Some((100.0, "USD", "KRW")));
        assert_eq!(parse("50 euros to won"), Some((50.0, "EUR", "KRW")));
        assert_eq!(parse("3 km in miles"), None);
        assert_eq!(parse("100 usd"), None);
    }

    #[test]
    fn cross_rates() {
        let rates: HashMap<String, f64> =
            [("EUR", 1.0), ("USD", 1.1), ("KRW", 1463.0)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let krw = convert_with(100.0, "USD", "KRW", &rates).unwrap();
        assert!((krw - 133_000.0).abs() < 1.0, "{krw}");
        assert_eq!(convert_with(1.0, "USD", "XYZ", &rates), None);
    }
}
