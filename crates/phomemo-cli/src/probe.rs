//! Talks to a Phomemo M02S from a Linux PC: ATT over an L2CAP socket.
//!
//! It was written to find out what the firmware has to send. It needs
//! neither BlueZ's D-Bus API nor a scan, so it works while another program
//! scans; the printer must be switched on and not connected to a phone.

use phomemo_core::raster::{band, feed, BAND, ROW, START, WIDTH};
use phomemo_core::text::Layout;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const AF_BLUETOOTH: libc::c_int = 31;
const BTPROTO_L2CAP: libc::c_int = 0;
/// The channel of the attribute protocol.
const ATT_CID: u16 = 4;
/// The largest MTU of the attribute protocol.
const MTU_MAX: u16 = 517;

pub struct Options {
    pub address: String,
    pub random: bool,
    pub print: bool,
    pub text: String,
    pub file: Option<PathBuf>,
    pub chunk: Option<usize>,
    pub gap: Duration,
    pub listen: Duration,
}

/// `struct sockaddr_l2`.
#[repr(C, packed)]
struct SockaddrL2 {
    family: u16,
    psm: u16,
    /// The low byte first.
    bdaddr: [u8; 6],
    cid: u16,
    /// 1: a public LE address, 2: a random one.
    kind: u8,
}

fn sockaddr(address: &str, kind: u8) -> Result<SockaddrL2, String> {
    let mut bdaddr = [0u8; 6];
    let mut parts = address.split(':');
    for b in bdaddr.iter_mut().rev() {
        *b = parts
            .next()
            .filter(|p| p.len() == 2)
            .and_then(|p| u8::from_str_radix(p, 16).ok())
            .ok_or_else(|| format!("{address}: not a Bluetooth address"))?;
    }
    if parts.next().is_some() {
        return Err(format!("{address}: not a Bluetooth address"));
    }
    Ok(SockaddrL2 {
        family: AF_BLUETOOTH as u16,
        psm: 0,
        bdaddr,
        cid: ATT_CID.to_le(),
        kind,
    })
}

fn os(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

struct Att {
    fd: libc::c_int,
    mtu: u16,
}

impl Drop for Att {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

impl Att {
    fn connect(address: &str, random: bool) -> Result<Self, String> {
        let peer = sockaddr(address, if random { 2 } else { 1 })?;
        let local = sockaddr("00:00:00:00:00:00", 1)?;
        let fd = unsafe { libc::socket(AF_BLUETOOTH, libc::SOCK_SEQPACKET, BTPROTO_L2CAP) };
        if fd < 0 {
            return Err(os("socket"));
        }
        let att = Att { fd, mtu: 23 };
        let len = std::mem::size_of::<SockaddrL2>() as libc::socklen_t;
        let as_ptr = |a: &SockaddrL2| a as *const SockaddrL2 as *const libc::sockaddr;
        if unsafe { libc::bind(fd, as_ptr(&local), len) } < 0 {
            return Err(os("bind"));
        }
        if unsafe { libc::connect(fd, as_ptr(&peer), len) } < 0 {
            return Err(os("connect"));
        }
        Ok(att)
    }

    fn send(&self, pdu: &[u8]) -> Result<(), String> {
        let n = unsafe { libc::send(self.fd, pdu.as_ptr().cast(), pdu.len(), 0) };
        if n < 0 {
            return Err(os("send"));
        }
        Ok(())
    }

    /// A PDU, or `None` when none comes in `wait`.
    fn receive(&self, wait: Duration) -> Result<Option<Vec<u8>>, String> {
        let mut poll = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = wait.as_millis().min(i32::MAX as u128) as i32;
        match unsafe { libc::poll(&mut poll, 1, ms) } {
            n if n < 0 => return Err(os("poll")),
            0 => return Ok(None),
            _ => {}
        }
        let mut buf = [0u8; 1024];
        let n = unsafe { libc::recv(self.fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
        match n {
            n if n < 0 => Err(os("recv")),
            0 => Err("the printer closed the connection".into()),
            n => Ok(Some(buf[..n as usize].to_vec())),
        }
    }

    /// Reads for `wait`, or until a PDU with an opcode in `want`; what the
    /// printer says meanwhile is printed.
    fn pump(&self, wait: Duration, want: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let Some(pdu) = self.receive(left)? else {
                return Ok(None);
            };
            match pdu[0] {
                op if want.contains(&op) => return Ok(Some(pdu)),
                0x1b if pdu.len() >= 3 => {
                    let handle = u16::from_le_bytes([pdu[1], pdu[2]]);
                    println!("notify {handle:#06x}: {}", hex(&pdu[3..]));
                }
                // The printer asks for the MTU.
                0x02 => self.send(&[0x03, MTU_MAX as u8, (MTU_MAX >> 8) as u8])?,
                _ => println!("unexpected {}", hex(&pdu)),
            }
        }
    }

    /// The answer to `pdu`: its response, or an error response.
    fn request(&self, pdu: &[u8]) -> Result<Vec<u8>, String> {
        self.send(pdu)?;
        self.pump(Duration::from_secs(10), &[pdu[0] + 1, 0x01])?
            .ok_or_else(|| format!("no answer to {}", hex(pdu)))
    }

    fn exchange_mtu(&mut self) -> Result<(), String> {
        let r = self.request(&[0x02, MTU_MAX as u8, (MTU_MAX >> 8) as u8])?;
        if r[0] == 0x03 && r.len() >= 3 {
            self.mtu = u16::from_le_bytes([r[1], r[2]]).min(MTU_MAX);
        }
        Ok(())
    }

    /// The primary services: first handle, last handle, UUID.
    fn services(&self) -> Result<Vec<(u16, u16, String)>, String> {
        let mut out = Vec::new();
        let mut start = 1u32;
        while start <= 0xffff {
            let r = self.request(&pdu(0x10, &[start as u16, 0xffff, 0x2800]))?;
            let Some(n) = entries(&r) else { break };
            for e in r[2..].chunks_exact(n) {
                let (a, b) = (le(e, 0), le(e, 2));
                out.push((a, b, uuid(&e[4..])));
                start = b as u32 + 1;
            }
        }
        Ok(out)
    }

    /// The characteristics in a range: declaration, properties, value
    /// handle, UUID.
    fn characteristics(&self, a: u16, b: u16) -> Result<Vec<(u16, u8, u16, String)>, String> {
        let mut out = Vec::new();
        let mut start = a as u32;
        while start <= b as u32 {
            let r = self.request(&pdu(0x08, &[start as u16, b, 0x2803]))?;
            let Some(n) = entries(&r) else { break };
            for e in r[2..].chunks_exact(n) {
                let decl = le(e, 0);
                out.push((decl, e[2], le(e, 3), uuid(&e[5..])));
                start = decl as u32 + 1;
            }
        }
        Ok(out)
    }

    /// The descriptors in a range: handle, UUID.
    fn descriptors(&self, a: u16, b: u16) -> Result<Vec<(u16, String)>, String> {
        let mut out = Vec::new();
        let mut start = a as u32;
        while start <= b as u32 {
            let r = self.request(&pdu(0x04, &[start as u16, b]))?;
            if r[0] == 0x01 || r.len() < 2 {
                break;
            }
            let n = if r[1] == 1 { 4 } else { 18 };
            for e in r[2..].chunks_exact(n) {
                let handle = le(e, 0);
                out.push((handle, uuid(&e[2..])));
                start = handle as u32 + 1;
            }
        }
        Ok(out)
    }

    fn read(&self, handle: u16) -> Result<Option<Vec<u8>>, String> {
        let r = self.request(&pdu(0x0a, &[handle]))?;
        Ok((r[0] != 0x01).then(|| r[1..].to_vec()))
    }

    /// A write that is answered.
    fn write(&self, handle: u16, value: &[u8]) -> Result<bool, String> {
        let mut p = pdu(0x12, &[handle]);
        p.extend_from_slice(value);
        Ok(self.request(&p)?[0] == 0x13)
    }

    /// A write without an answer.
    fn command(&self, handle: u16, value: &[u8]) -> Result<(), String> {
        let mut p = pdu(0x52, &[handle]);
        p.extend_from_slice(value);
        self.send(&p)
    }
}

fn pdu(op: u8, words: &[u16]) -> Vec<u8> {
    let mut out = vec![op];
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

/// The length of an entry in a list response; `None` for an error
/// response or an empty list.
fn entries(r: &[u8]) -> Option<usize> {
    (r[0] != 0x01 && r.len() > 2 && r[1] > 0).then(|| r[1] as usize)
}

fn le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A UUID as it is written: the high byte first.
fn uuid(bytes: &[u8]) -> String {
    bytes.iter().rev().map(|b| format!("{b:02x}")).collect()
}

const PROPS: [&str; 6] = [
    "broadcast",
    "read",
    "write-without-response",
    "write",
    "notify",
    "indicate",
];

/// A ruler that shows the width, the bit order and the line order.
fn pattern() -> Vec<u8> {
    let mut rows = Vec::new();
    // A full-width bar.
    for _ in 0..8 {
        rows.extend_from_slice(&[0xff; ROW]);
    }
    // A tick every 8 dots, a long one every 64.
    for y in 0..24 {
        let mut row = [0u8; ROW];
        for x in (0..WIDTH).step_by(8) {
            if y < 8 || x % 64 == 0 {
                row[x / 8] |= 0x80;
            }
        }
        rows.extend_from_slice(&row);
    }
    // A wedge: wide on the left at the top.
    for y in 0..48 {
        let mut row = [0u8; ROW];
        for x in 0..WIDTH - y * 12 {
            row[x / 8] |= 0x80 >> (x % 8);
        }
        rows.extend_from_slice(&row);
    }
    // A checkerboard of 8 dots.
    for y in 0..16 {
        let pair = if (y / 8) % 2 == 0 {
            [0xff, 0x00]
        } else {
            [0x00, 0xff]
        };
        for _ in 0..ROW / 2 {
            rows.extend_from_slice(&pair);
        }
    }
    rows
}

/// The stream that prints the pattern and `text` under it.
fn test_job(text: &str) -> Vec<u8> {
    let mut rows = pattern();
    if !text.is_empty() {
        rows.extend_from_slice(&[0u8; ROW * 8]);
        let layout = Layout::new(text, 2);
        for i in 0..layout.lines() {
            rows.extend_from_slice(&layout.line(i).unwrap_or_default());
        }
    }
    let mut out = START.to_vec();
    for rows in rows.chunks(BAND * ROW) {
        out.extend_from_slice(&band(rows));
    }
    out.extend_from_slice(&feed(4));
    out
}

pub fn run(o: Options) -> Result<(), String> {
    let mut att = Att::connect(&o.address, o.random)?;
    att.exchange_mtu()?;
    println!("connected, MTU {}", att.mtu);
    let mut tx = None;
    for (a, b, service) in att.services()? {
        println!("service {service} handles {a:#06x}-{b:#06x}");
        let chars = att.characteristics(a, b)?;
        for (i, (_, props, value, cu)) in chars.iter().enumerate() {
            let names: Vec<&str> = PROPS
                .iter()
                .enumerate()
                .filter(|(bit, _)| props >> bit & 1 != 0)
                .map(|(_, n)| *n)
                .collect();
            println!(
                "  characteristic {cu} value {value:#06x} [{}]",
                names.join(",")
            );
            if props & 0x02 != 0 {
                if let Some(v) = att.read(*value)? {
                    println!("    value {} {:?}", hex(&v), String::from_utf8_lossy(&v));
                }
            }
            let end = chars.get(i + 1).map_or(b, |next| next.0 - 1);
            if *value < end {
                for (handle, du) in att.descriptors(value + 1, end)? {
                    println!("    descriptor {du} at {handle:#06x}");
                    if du == "2902" && props & 0x30 != 0 {
                        let on = if props & 0x10 != 0 { [1, 0] } else { [2, 0] };
                        let ok = att.write(handle, &on)?;
                        println!("    notifications {}", if ok { "on" } else { "refused" });
                    }
                }
            }
            if cu == "ff02" || cu == "0000ff02" {
                tx = Some(*value);
            }
        }
    }

    if o.print || o.file.is_some() {
        let tx = tx.ok_or("no characteristic ff02 to write to")?;
        let data = match &o.file {
            Some(path) => std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?,
            None => test_job(&o.text),
        };
        let chunk = o.chunk.unwrap_or(att.mtu as usize - 3).max(1);
        println!("sending {} bytes in writes of {chunk}", data.len());
        let start = Instant::now();
        for part in data.chunks(chunk) {
            att.command(tx, part)?;
            att.pump(o.gap, &[])?;
        }
        println!("sent in {:.1} s", start.elapsed().as_secs_f32());
    }
    // What the printer says by itself, or while it prints.
    att.pump(o.listen, &[])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pattern_is_a_bar_ticks_a_wedge_and_a_checkerboard() {
        let pattern = pattern();
        let rows: Vec<&[u8]> = pattern.chunks(ROW).collect();
        assert_eq!(rows.len(), 96);
        assert!(rows[0].iter().all(|b| *b == 0xff));
        assert!(rows[8].iter().all(|b| *b == 0x80));
        assert!(rows[16]
            .iter()
            .enumerate()
            .all(|(i, b)| *b == if i % 8 == 0 { 0x80 } else { 0 }));
        // The wedge loses 12 dots a row from the right.
        assert!(rows[32].iter().all(|b| *b == 0xff));
        assert_eq!(rows[33][ROW - 2..], [0xf0, 0x00]);
        assert_eq!(rows[80][..2], [0xff, 0x00]);
        assert_eq!(rows[88][..2], [0x00, 0xff]);
    }

    #[test]
    fn a_test_job_is_one_raster_between_the_start_and_the_feed() {
        let job = test_job("");
        assert!(job.starts_with(START));
        let raster = &job[START.len()..];
        assert_eq!(raster[..8], [0x1d, 0x76, 0x30, 0x00, 72, 0, 96, 0]);
        assert_eq!(job.len(), START.len() + 8 + 96 * ROW + feed(4).len());
    }

    #[test]
    fn an_address_is_stored_low_byte_first() {
        let a = sockaddr("11:22:33:44:55:66", 1).unwrap();
        assert_eq!({ a.bdaddr }, [0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        assert!(sockaddr("11:22:33:44:55", 1).is_err());
        assert!(sockaddr("11:22:33:44:55:66:00", 1).is_err());
    }
}
