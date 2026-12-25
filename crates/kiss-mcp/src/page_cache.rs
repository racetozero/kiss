//! The results that a server allows a client to keep for a time (`ttlMs`), for one connection.
//!
//! A result stays after its time, because it still serves when the server cannot be reached. A
//! notice that a list changed removes the lists of its kind.

use serde_json::Value;
use std::time::{Duration, Instant};

const MAX_TIME: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_RESULTS: usize = 512;

#[derive(Default)]
pub(crate) struct PageCache {
    /// Oldest first.
    results: Vec<Kept>,
    /// Changes with every notice, so that a request that was in flight then does not store what it
    /// got before the change.
    generation: u64,
}

struct Kept {
    key: String,
    result: Value,
    expires: Instant,
}

impl PageCache {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// A result whose time is not over.
    pub fn fresh(&self, key: &str) -> Option<Value> {
        self.find(key, Instant::now())
            .filter(|(_, left)| !left.is_zero())
            .map(|(result, _)| result)
    }

    /// A result of any age, for a server that cannot be reached.
    pub fn any(&self, key: &str) -> Option<Value> {
        self.find(key, Instant::now() + MAX_TIME)
            .map(|(result, _)| result)
    }

    /// A result with the time that it has left at `now`, which it also says itself.
    fn find(&self, key: &str, now: Instant) -> Option<(Value, Duration)> {
        let kept = self.results.iter().find(|kept| kept.key == key)?;
        let left = kept.expires.saturating_duration_since(now);
        let mut result = kept.result.clone();
        result["ttlMs"] = (left.as_millis() as u64).into();
        Some((result, left))
    }

    /// Keeps a result for as long as it says. `generation` is that of the time when the request
    /// went out.
    pub fn keep(&mut self, key: String, result: &Value, generation: u64) {
        let time = Duration::from_millis(result["ttlMs"].as_u64().unwrap_or(0)).min(MAX_TIME);
        if time.is_zero() || generation != self.generation {
            return;
        }
        self.forget(&key);
        if self.results.len() == MAX_RESULTS {
            self.results.remove(0);
        }
        self.results.push(Kept {
            key,
            result: result.clone(),
            expires: Instant::now() + time,
        });
    }

    pub fn forget(&mut self, key: &str) {
        self.results.retain(|kept| kept.key != key);
    }

    /// Forgets every result of a method, or of one resource, and what is on its way.
    pub fn invalidate(&mut self, prefix: &str) {
        self.generation += 1;
        self.results.retain(|kept| !kept.key.starts_with(prefix));
    }

    /// Forgets what a notice of the server makes invalid.
    pub fn notice(&mut self, method: &str, params: &Value) {
        match method {
            "notifications/tools/list_changed" => self.invalidate("tools/list:"),
            "notifications/prompts/list_changed" => self.invalidate("prompts/list:"),
            "notifications/resources/list_changed" => self.invalidate("resources/list:"),
            "notifications/resources/updated" if params["uri"].is_string() => {
                self.invalidate(&key("resources/read", &params["uri"]));
            }
            _ => {}
        }
    }
}

/// The key of one page of a list, by its cursor, or of a resource, by its URI.
pub(crate) fn key(method: &str, which: &Value) -> String {
    format!("{method}:{which}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_result_is_kept_for_its_time_or_until_a_notice() {
        let mut cache = PageCache::default();
        let page = key("tools/list", &Value::Null);
        cache.keep(page.clone(), &json!({"tools": [], "ttlMs": 60_000}), 0);
        cache.keep("other".into(), &json!({"ttlMs": 0}), 0);
        assert!(cache.fresh("other").is_none());
        assert!(cache.fresh(&page).unwrap()["ttlMs"].as_u64().unwrap() <= 60_000);
        assert_eq!(cache.any(&page).unwrap()["ttlMs"], 0);

        cache.notice("notifications/tools/list_changed", &Value::Null);
        assert!(cache.any(&page).is_none());
        // This answer is from before the notice.
        cache.keep(page.clone(), &json!({"tools": [], "ttlMs": 60_000}), 0);
        assert!(cache.any(&page).is_none());
    }
}
