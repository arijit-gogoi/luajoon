//! The semaphores of `luajoon.limits`: how much of something all Luas do at once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;

/// Every semaphore by its name, with its size. The first use of a name makes it.
#[derive(Default)]
pub struct Semaphores {
    all: Mutex<HashMap<String, (usize, Arc<Semaphore>)>>,
}

impl Semaphores {
    /// Fails if there is one with this name and another size.
    pub fn find(&self, name: String, size: usize) -> Result<Arc<Semaphore>, String> {
        let mut all = self.all.lock().unwrap_or_else(|e| e.into_inner());
        let wrong = |other| format!("the semaphore `{name}` is {other} elsewhere in the program, not {size}");
        if let Some((other, found)) = all.get(&name) {
            return if *other == size { Ok(found.clone()) } else { Err(wrong(other)) };
        }
        let new = Arc::new(Semaphore::new(size.min(Semaphore::MAX_PERMITS)));
        all.insert(name, (size, new.clone()));
        Ok(new)
    }
}
