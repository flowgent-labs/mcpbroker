mod memory;
mod redis;

use anyhow::Result;

use crate::config::{CacheConfig, CacheProvider, SecretConfig};

use self::{memory::MemoryCache, redis::RedisCache};

use std::time::{Duration, Instant};

pub struct Cached<T> {
    value: T,
    expires: Instant,
}

impl<T> Cached<T> {
    pub fn new(value: T, ttl: Duration) -> Self {
        Self {
            value,
            expires: Instant::now() + ttl,
        }
    }

    pub fn get(&self) -> Option<&T> {
        (Instant::now() < self.expires).then_some(&self.value)
    }
}

pub struct Cache {
    backend: Backend,
    ttl: Duration,
}

enum Backend {
    Memory(MemoryCache),
    Redis(RedisCache),
}

impl Cache {
    pub async fn connect(config: &CacheConfig, secrets: &SecretConfig) -> Result<Self> {
        let backend = match config.provider {
            CacheProvider::Memory => Backend::Memory(MemoryCache::new(&config.memory)?),
            CacheProvider::Redis => {
                Backend::Redis(RedisCache::connect(&config.redis, secrets).await?)
            }
        };
        Ok(Self {
            backend,
            ttl: config.memory.ttl,
        })
    }

    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        if self.ttl.is_zero() {
            return Ok(None);
        }
        match &self.backend {
            Backend::Memory(cache) => Ok(cache.get(key).await),
            Backend::Redis(cache) => cache.get(key).await,
        }
    }

    pub async fn put(&self, key: &str, value: Vec<u8>) -> Result<()> {
        if self.ttl.is_zero() {
            return Ok(());
        }
        match &self.backend {
            Backend::Memory(cache) => {
                cache.put(key, value).await;
                Ok(())
            }
            Backend::Redis(cache) => cache.put(key, value, self.ttl).await,
        }
    }
}
