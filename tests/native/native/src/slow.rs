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

/// luajoon: slow
pub fn breaks() {
    panic!("no way");
}

/// Should be marked as slow.
pub fn blocks(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}
