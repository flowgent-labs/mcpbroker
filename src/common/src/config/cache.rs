use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheConfig {
    pub provider: CacheProvider,
    pub memory: MemoryConfig,
    pub redis: RedisConfig,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub enum CacheProvider {
    #[default]
    Memory,
    Redis,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryConfig {
    pub initial_capacity: usize,
    pub max_capacity: usize,
    #[serde(with = "humantime_serde")]
    pub ttl: Duration,
    pub eviction_policy: EvictionPolicy,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            initial_capacity: 32,
            max_capacity: 65535,
            ttl: Duration::from_secs(300),
            eviction_policy: EvictionPolicy::Lru,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum EvictionPolicy {
    #[serde(rename = "LRU")]
    Lru,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RedisConfig {
    pub nodes: Vec<String>,
    pub username: String,
    pub secret_ref: String,
    pub key_prefix: String,
    #[serde(with = "humantime_serde")]
    pub connection_timeout: Duration,
    #[serde(with = "humantime_serde")]
    pub response_timeout: Duration,
    pub retries: u32,
    #[serde(with = "humantime_serde")]
    pub max_retry_wait: Duration,
    #[serde(with = "humantime_serde")]
    pub min_retry_wait: Duration,
    pub read_from_replica: bool,
}

impl Default for RedisConfig {
    fn default() -> Self {
        Self {
            nodes: vec![],
            username: "default".into(),
            secret_ref: String::new(),
            key_prefix: "mcpbroker".into(),
            connection_timeout: Duration::from_secs(3),
            response_timeout: Duration::from_secs(6),
            retries: 8,
            max_retry_wait: Duration::from_secs(65),
            min_retry_wait: Duration::from_millis(1280),
            read_from_replica: false,
        }
    }
}
