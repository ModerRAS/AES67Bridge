//! aes67-reorder: a deterministic RTP reordering shim for receiver tests.
//!
//! Joins one RTP multicast flow, forwards every packet to another address, and
//! every `--every-sec` seconds holds ONE packet back for `--depth` packets, so
//! that packet arrives after its successors. That is the exact shape receivers
//! report as "sequence went backwards by N" -- reproducible, and always the same
//! N, unlike `tc netem reorder`, which is probabilistic.
//!
//! No audio is produced or modified: packets are forwarded byte for byte.

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const USAGE: &str = "aes67-reorder --in GROUP:PORT --out ADDR:PORT [--iface IP] [--depth 43] \
[--depth-ms MS] [--ptime-us US] [--every-sec 10] [--once] [--seconds S] [--selftest]";

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// Holds one packet back while the next `depth` packets go out ahead of it.
struct Reorder {
    depth: u32,
    hold_left: u32,
    pending: Option<Vec<u8>>,
    reorders: u64,
    /// Sequence number of the last packet actually forwarded.
    last_out: Option<u16>,
}

impl Reorder {
    fn new(depth: u32) -> Self {
        Self {
            depth,
            hold_left: 0,
            pending: None,
            reorders: 0,
            last_out: None,
        }
    }

    /// True while a packet is being held, i.e. new packets are still going out
    /// ahead of the one waiting in `pending`.
    fn holding(&self) -> bool {
        self.hold_left > 0
    }

    /// Feed one packet. Returns the packets to forward, in order.
    fn push(&mut self, packet: Vec<u8>, hold_this: bool) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if hold_this && !self.holding() && self.pending.is_none() {
            self.pending = Some(packet);
            self.hold_left = self.depth;
            return out;
        }
        out.push(packet);
        if self.holding() {
            self.hold_left -= 1;
            if self.hold_left == 0 {
                if let Some(held) = self.pending.take() {
                    out.push(held);
                    self.reorders += 1;
                }
            }
        }
        for p in &out {
            if let Some(s) = seq_of(p) {
                if let Some(prev) = self.last_out {
                    if s.wrapping_sub(prev) > u16::MAX / 2 && prev.wrapping_sub(s) < 32768 {
                        eprintln!("REORDER depth={} prev_seq={} seq={}", prev.wrapping_sub(s), prev, s);
                    }
                }
                self.last_out = Some(s);
            }
        }
        out
    }
}

fn seq_of(packet: &[u8]) -> Option<u16> {
    if packet.len() < 4 || packet[0] >> 6 != 2 {
        return None;
    }
    Some(u16::from_be_bytes([packet[2], packet[3]]))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return;
    }
    let ptime_us: f64 = arg_value(&args, "--ptime-us")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(2000.0_f64)
        .max(1.0_f64);
    // Depth is what a receiver reports (packets late), but its ring and its
    // playout delay are measured in milliseconds. Asking for depth in ms keeps
    // both sides talking about the same thing.
    let depth: u32 = match arg_value(&args, "--depth-ms") {
        Some(ms) => {
            let ms: f64 = match ms.parse::<f64>() {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("bad --depth-ms {ms}: {e}");
                    std::process::exit(2);
                }
            };
            ((ms * 1000.0) / ptime_us).round().max(1.0) as u32
        }
        None => arg_value(&args, "--depth")
            .and_then(|v| v.parse().ok())
            .unwrap_or(43),
    };
    let depth_ms = f64::from(depth) * ptime_us / 1000.0;
    let every_ms: u64 = arg_value(&args, "--every-sec")
        .and_then(|v| v.parse::<f64>().ok())
        .map(|s| (s * 1000.0) as u64)
        .unwrap_or(10_000);
    let once = args.iter().any(|a| a == "--once");

    if args.iter().any(|a| a == "--selftest") {
        std::process::exit(selftest(depth));
    }

    let (Some(in_addr), Some(out_addr)) = (
        arg_value(&args, "--in"),
        arg_value(&args, "--out"),
    ) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let in_addr: SocketAddr = match in_addr.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("bad --in {in_addr}: {e}");
            std::process::exit(2);
        }
    };
    let out_addr: SocketAddr = match out_addr.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("bad --out {out_addr}: {e}");
            std::process::exit(2);
        }
    };
    let iface = arg_value(&args, "--iface").unwrap_or_else(|| "0.0.0.0".to_string());
    let iface: Ipv4Addr = match iface.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("bad --iface {iface}: {e}");
            std::process::exit(2);
        }
    };
    let seconds: f64 = arg_value(&args, "--seconds")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);

    let socket = match UdpSocket::bind(("0.0.0.0", in_addr.port())) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bind {}: {e}", in_addr.port());
            std::process::exit(1);
        }
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let group = match in_addr.ip() {
        std::net::IpAddr::V4(v4) => v4,
        other => {
            eprintln!("--in must be an IPv4 multicast group, got {other}");
            std::process::exit(2);
        }
    };
    if let Err(e) = socket.join_multicast_v4(&group, &iface) {
        eprintln!("join {group} on {iface}: {e}");
        std::process::exit(1);
    }
    let out = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(e) => {
            eprintln!("bind out: {e}");
            std::process::exit(1);
        }
    };
    println!(
        "aes67-reorder: {} -> {} depth={} (= {:.1} ms at {} us ptime) every={}ms{}",
        in_addr,
        out_addr,
        depth,
        depth_ms,
        ptime_us,
        every_ms,
        if once { " once" } else { "" }
    );

    let mut reorder = Reorder::new(depth);
    let mut buf = vec![0u8; 2048];
    let started = Instant::now();
    let mut next_hold = started;
    let mut holds_done = 0u64;
    let mut packets = 0u64;
    loop {
        if seconds > 0.0 && started.elapsed().as_secs_f64() >= seconds {
            break;
        }
        match socket.recv_from(&mut buf) {
            Ok((n, _)) => {
                packets += 1;
                let now = Instant::now();
                let hold = !reorder.holding()
                    && reorder.pending.is_none()
                    && now >= next_hold
                    && (!once || holds_done == 0);
                if hold {
                    holds_done += 1;
                    next_hold = now + Duration::from_millis(every_ms);
                    println!("holding the next packet for {depth} packets");
                }
                for packet in reorder.push(buf[..n].to_vec(), hold) {
                    if let Err(e) = out.send_to(&packet, out_addr) {
                        eprintln!("send: {e}");
                    }
                }
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => {
                eprintln!("recv: {e}");
                break;
            }
        }
    }
    println!(
        "forwarded {packets} packets, {} reordered, {} hold(s)",
        reorder.reorders, holds_done
    );
    let _ = std::io::stdout().flush();
}

/// Runs the state machine over 1000 synthetic packets and checks that exactly
/// one packet is delivered `depth` slots late, and nothing else changes order.
fn selftest(depth: u32) -> i32 {
    let mut r = Reorder::new(depth);
    let mut order: Vec<u16> = Vec::new();
    let total: u16 = 1000;
    let hold_at: u16 = 10;
    for i in 0..total {
        let mut packet = vec![0x80u8, 97, 0, 0];
        packet[2..4].copy_from_slice(&i.to_be_bytes());
        let hold = i == hold_at;
        for p in r.push(packet, hold) {
            order.push(seq_of(&p).unwrap());
        }
    }
    // Every packet must be delivered exactly once.
    if order.len() != total as usize {
        println!("FAIL: delivered {} of {total} packets", order.len());
        return 1;
    }
    let mut expected: Vec<u16> = (0..total).collect();
    let held = expected.remove(hold_at as usize);
    expected.insert((hold_at as usize + depth as usize).min(expected.len()), held);
    if order != expected {
        println!("FAIL: unexpected delivery order");
        println!("  got      {:?}", &order[..20.min(order.len())]);
        println!("  expected {:?}", &expected[..20.min(expected.len())]);
        return 1;
    }
    println!(
        "PASS: packet {hold_at} delivered after {} packets, depth as requested",
        depth
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_delivered_depth_slots_late_is_the_only_inversion() {
        // The receiver-side claim is always "the sequence went back by N"; this
        // pins the shim to deliver exactly that and nothing else.
        for depth in [1u32, 2, 7, 43, 100] {
            assert_eq!(selftest(depth), 0, "depth {depth} did not match");
        }
    }
}
