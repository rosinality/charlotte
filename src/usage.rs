//! What you open, and when: `~/Library/Application Support/charlotte/usage.json`.
//! Each use counts for less as it ages (half after two weeks), so what you
//! use often *and* recently ranks first, and the empty search lists it.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Uses older than this count half.
const HALF_LIFE_DAYS: f64 = 14.;
/// Uses kept per item.
const KEEP: usize = 20;
/// The most a match can gain from use (a prefix match is worth 200).
const MAX_BONUS: f64 = 150.;

#[derive(Default, Serialize, Deserialize)]
pub struct Usage {
    #[serde(skip)]
    path: Option<PathBuf>,
    /// Usage key -> Unix times of its uses, oldest first.
    uses: HashMap<String, Vec<u64>>,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Usage {
    pub fn load() -> Self {
        let path = crate::config::dir().join("usage.json");
        let mut usage: Usage =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        usage.path = Some(path);
        usage
    }

    pub fn record(&mut self, key: &str) {
        let uses = self.uses.entry(key.to_string()).or_default();
        uses.push(now());
        if uses.len() > KEEP {
            uses.remove(0);
        }
        if let Some(path) = &self.path {
            if let Ok(bytes) = serde_json::to_vec(self) {
                let _ = std::fs::write(path, bytes);
            }
        }
    }

    fn frecency(&self, key: &str, now: u64) -> f64 {
        self.uses.get(key).map_or(0., |uses| {
            uses.iter()
                .map(|&t| 0.5f64.powf(now.saturating_sub(t) as f64 / 86_400. / HALF_LIFE_DAYS))
                .sum()
        })
    }

    /// The ranking bonus for a matching item: grows with frecency, levels off.
    pub fn bonus(&self, key: &str) -> u32 {
        let f = self.frecency(key, now());
        (MAX_BONUS * (1. - (-f / 3.).exp())) as u32
    }

    /// The `n` most used keys, best first.
    pub fn top(&self, n: usize) -> Vec<String> {
        let now = now();
        let mut keys: Vec<(f64, &String)> = self.uses.keys().map(|k| (self.frecency(k, now), k)).collect();
        keys.sort_by(|a, b| b.0.total_cmp(&a.0));
        keys.into_iter().filter(|(f, _)| *f > 0.05).take(n).map(|(_, k)| k.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_and_frequent_rank_first() {
        let mut u = Usage::default();
        let day = 86_400;
        let t = now();
        u.uses.insert("old".into(), vec![t - 60 * day; 10]);
        u.uses.insert("often".into(), vec![t - day; 5]);
        u.uses.insert("once".into(), vec![t]);
        assert_eq!(u.top(3), vec!["often", "once", "old"]);
        assert!(u.bonus("often") > u.bonus("once"));
        assert!(u.bonus("often") <= MAX_BONUS as u32);
        assert_eq!(u.bonus("never"), 0);
    }
}
