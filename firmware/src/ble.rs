//! The printer's Bluetooth LE connection (see `components/phomemo_bt`):
//! blocking calls, for one thread at a time ([`crate::printer`] sees to
//! that).

use std::time::Duration;

extern "C" {
    fn phomemo_bt_start() -> i32;
    fn phomemo_bt_connect(addr: *const u8, timeout_ms: u32) -> i32;
    fn phomemo_bt_mtu() -> i32;
    fn phomemo_bt_write(data: *const u8, len: u16) -> i32;
    fn phomemo_bt_paper(timeout_ms: u32) -> i32;
    fn phomemo_bt_wait_printed(timeout_ms: u32) -> i32;
    fn phomemo_bt_disconnect();
    fn phomemo_bt_stats(out: *mut u32);
}

/// A result of the C side in words.
fn explain(code: i32) -> String {
    match code {
        -1 | 13 => "no answer in time".into(), // BLE_HS_ETIMEOUT
        -2 => "Bluetooth is not ready yet".into(),
        -3 => "this is not a Phomemo printer (no service ff00)".into(),
        6 => "out of memory for Bluetooth".into(), // BLE_HS_ENOMEM
        7 => "the connection ended".into(),        // BLE_HS_ENOTCONN
        other => format!("Bluetooth error {other} ({other:#x})"),
    }
}

fn check(code: i32) -> Result<(), String> {
    match code {
        0 => Ok(()),
        other => Err(explain(other)),
    }
}

/// Starts the controller and the host.
pub fn start() -> Result<(), String> {
    match unsafe { phomemo_bt_start() } {
        0 => Ok(()),
        e => Err(format!("esp_err {e:#x}")),
    }
}

/// A connection to the printer; dropping it disconnects.
pub struct Connection {
    /// Bytes of one write.
    chunk: usize,
}

impl Connection {
    /// `address`: the lowest byte first.
    pub fn open(address: [u8; 6], timeout: Duration) -> Result<Self, String> {
        check(unsafe { phomemo_bt_connect(address.as_ptr(), timeout.as_millis() as u32) })?;
        let mtu = unsafe { phomemo_bt_mtu() };
        Ok(Connection {
            chunk: (mtu as usize).saturating_sub(3).clamp(20, 244),
        })
    }

    /// Writes all of `data`, pausing `pace` after each write.
    pub fn write(&self, data: &[u8], pace: Duration) -> Result<(), String> {
        for part in data.chunks(self.chunk) {
            check(unsafe { phomemo_bt_write(part.as_ptr(), part.len() as u16) })?;
            std::thread::sleep(pace);
        }
        Ok(())
    }

    /// Whether the printer has paper over its sensor; `None` when it does
    /// not say. Without paper it takes a job, moves nothing, and may still
    /// say that it printed.
    pub fn has_paper(&self) -> Option<bool> {
        match unsafe { phomemo_bt_paper(2000) } {
            0x89 => Some(true),
            0x88 => Some(false),
            _ => None,
        }
    }

    /// Whether the printer said that it printed within `timeout`.
    pub fn wait_printed(&self, timeout: Duration) -> bool {
        unsafe { phomemo_bt_wait_printed(timeout.as_millis() as u32) == 0 }
    }
}

impl Connection {
    /// The connection in numbers, for finding faults.
    pub fn stats(&self) -> String {
        let mut s = [0u32; 6];
        unsafe { phomemo_bt_stats(s.as_mut_ptr()) };
        format!(
            "MTU {}, handles {:#x} {:#x} {:#x}, {} notifications, the last {:08x}",
            s[5], s[2], s[3], s[4], s[0], s[1]
        )
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe { phomemo_bt_disconnect() }
    }
}
