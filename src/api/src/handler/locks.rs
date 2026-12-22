use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

#[derive(Default)]
pub(super) struct ResourceLocks(Mutex<BTreeMap<String, Weak<AsyncMutex<()>>>>);

impl ResourceLocks {
    pub(super) async fn acquire(&self, name: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut keys = self.0.lock().unwrap_or_else(|error| error.into_inner());
            keys.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = keys.get(name).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(AsyncMutex::new(()));
                keys.insert(name.into(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }
}
