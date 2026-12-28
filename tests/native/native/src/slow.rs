use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

pub struct Late {
    pub ms: u64,
}

/// Takes `ms` milliseconds.
///
/// luajoon: slow
pub fn doze(ms: u64, text: &str) -> Result<String, Late> {
    std::thread::sleep(Duration::from_millis(ms));
    if ms > 400 {
        return Err(Late { ms });
    }
    Ok(format!("{text} after {ms}"))
}

/// Takes a moment, and gives the same for the same text.
///
/// luajoon: slow
/// luajoon: pure
pub fn drawn(text: &str) -> String {
    std::thread::sleep(Duration::from_millis(5));
    DRAWN.fetch_add(1, Ordering::Relaxed);
    format!("[{text}]")
}

static DRAWN: AtomicU32 = AtomicU32::new(0);

/// How often `drawn` ran.
pub fn times_drawn() -> u32 {
    DRAWN.load(Ordering::Relaxed)
}

/// luajoon: slow
pub fn breaks() {
    panic!("no way");
}

/// Should be marked as slow.
pub fn blocks(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}
