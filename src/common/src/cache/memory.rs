use std::time::Duration;

use anyhow::{ensure, Result};
use hashlink::LinkedHashMap;
use tokio::sync::Mutex;

use crate::config::{EvictionPolicy, MemoryConfig};

use super::Cached;

pub(super) struct MemoryCache {
    entries: Mutex<LinkedHashMap<String, Cached<Vec<u8>>>>,
    capacity: usize,
    ttl: Duration,
}

impl MemoryCache {
    pub(super) fn new(config: &MemoryConfig) -> Result<Self> {
        ensure!(
            config.max_capacity > 0 && config.initial_capacity <= config.max_capacity,
            "invalid memory cache capacity"
        );
        match config.eviction_policy {
            EvictionPolicy::Lru => Ok(Self {
                entries: Mutex::new(LinkedHashMap::with_capacity(config.initial_capacity)),
                capacity: config.max_capacity,
                ttl: config.ttl,
            }),
        }
    }

    pub(super) async fn get(&self, key: &str) -> Option<Vec<u8>> {
        let mut entries = self.entries.lock().await;
        let value = entries.to_back(key).and_then(|item| item.get().cloned());
        if value.is_none() {
            entries.remove(key);
        }
        value
    }

    pub(super) async fn put(&self, key: &str, value: Vec<u8>) {
        if self.ttl.is_zero() {
            return;
        }
        let mut entries = self.entries.lock().await;
        entries.insert(key.into(), Cached::new(value, self.ttl));
        if entries.len() > self.capacity {
            entries.pop_front();
        }
    }
}
