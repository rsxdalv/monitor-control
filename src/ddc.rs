//! The boundary to the monitor, plus the retry rules that sit on top of it (`ddc.py`).

use std::sync::Arc;

/// The raw operating-system calls. The real one is `win::ddc`; tests use a fake monitor.
pub trait Ddc: Send + Sync {
    /// Every physical monitor as (handle, device interface id).
    fn enumerate(&self) -> Vec<(isize, String)>;
    fn get_vcp(&self, handle: isize, code: u8) -> Option<(u32, u32)>;
    fn set_vcp(&self, handle: isize, code: u8, value: u32) -> bool;
    fn destroy(&self, handle: isize);
    fn sleep_ms(&self, ms: u64);
    /// A monotonic clock.
    fn now_ms(&self) -> u64;
}

/// (current, maximum), or `None` if the monitor does not answer.
pub type Reply = Option<(u32, u32)>;

#[derive(Clone)]
pub struct Monitor {
    /// Distinguishes this object from a later one for the same screen.
    pub uid: u64,
    pub handle: isize,
    /// e.g. "MSI3BC6"
    pub hardware_id: String,
    ddc: Arc<dyn Ddc>,
}

impl Monitor {
    pub fn new(uid: u64, handle: isize, hardware_id: String, ddc: Arc<dyn Ddc>) -> Self {
        Monitor { uid, handle, hardware_id, ddc }
    }

    pub fn get(&self, code: u8) -> Reply {
        for _ in 0..4 {
            if let Some(reply) = self.ddc.get_vcp(self.handle, code) {
                return Some(reply);
            }
            self.ddc.sleep_ms(60);
        }
        None
    }

    pub fn set(&self, code: u8, value: u32) -> bool {
        for _ in 0..3 {
            if self.ddc.set_vcp(self.handle, code, value) {
                return true;
            }
            self.ddc.sleep_ms(60);
        }
        false
    }

    pub fn close(&self) {
        self.ddc.destroy(self.handle);
    }
}

/// The model part of a device interface id such as `\\?\DISPLAY#MSI3BC6#5&...`.
pub fn hardware_id(device_id: &str) -> String {
    device_id.split('#').nth(1).unwrap_or(device_id).to_string()
}
