//! txstall: sample the ethernet MAC's transmit counter at high rate and print
//! every interval where it stops advancing.
//!
//! Why: the 40-48 ms holds khaen sees on the wire are shared by both our
//! streams and are released simultaneously, which points at one gate in front
//! of the wire -- an 802.3x PAUSE from the switch is the classic candidate. A
//! held MAC stops draining its ring, so tx_packets flatlines while the daemon
//! keeps handing it packets. Shell sampling could not resolve it (87 ms per
//! sample); this reaches 5 ms.

use std::fs;
use std::io::Write;
use std::time::{Duration, Instant};

fn tx_packets() -> Option<u64> {
    let text = fs::read_to_string("/sys/class/net/eth0/statistics/tx_packets").ok()?;
    text.trim().parse().ok()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let secs: f64 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(120.0);
    let out_path = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| "/data/aes67bridge/txstall.log".to_string());
    let step = Duration::from_micros(5000);

    let file = fs::File::create(&out_path).expect("create log");
    let mut out = std::io::BufWriter::new(file);
    let start = Instant::now();
    let mut first = None;
    let mut worst = Duration::ZERO;
    let mut stalls = 0usize;
    let mut samples = 0u64;

    let mut last_packets = tx_packets().unwrap_or(0);
    let mut last_change = start;
    let _ = writeln!(out, "# txstall start, step 5ms, target {secs}s");

    while start.elapsed() < Duration::from_secs_f64(secs) {
        let now = Instant::now();
        let packets = match tx_packets() {
            Some(v) => v,
            None => {
                let _ = writeln!(out, "# read failed at {:?}", now - start);
                break;
            }
        };
        samples += 1;
        first.get_or_insert(packets);
        if packets != last_packets {
            let flat = now - last_change;
            if flat >= Duration::from_millis(8) {
                stalls += 1;
                if flat > worst {
                    worst = flat;
                }
                let _ = writeln!(
                    out,
                    "STALL flat_ms={:.1} advance={} at_mono_ms={}",
                    flat.as_secs_f64() * 1000.0,
                    packets - last_packets,
                    (now - start).as_millis(),
                );
            }
            last_packets = packets;
            last_change = now;
        }
        let _ = writeln!(out, "{} {}", (now - start).as_micros(), packets);
        let target = now + step;
        let now2 = Instant::now();
        if target > now2 {
            std::thread::sleep(target - now2);
        }
    }
    let total = start.elapsed();
    let delta = last_packets.saturating_sub(first.unwrap_or(0));
    let _ = writeln!(
        out,
        "# samples={samples} span={:.3}s rate={:.1}Hz tx_delta={delta} stalls={stalls} worst_flat_ms={:.1}",
        total.as_secs_f64(),
        samples as f64 / total.as_secs_f64(),
        worst.as_secs_f64() * 1000.0,
    );
    let _ = out.flush();
    println!(
        "samples={samples} rate={:.1}Hz tx_delta={delta} stalls={stalls} worst_flat_ms={:.1}",
        samples as f64 / total.as_secs_f64(),
        worst.as_secs_f64() * 1000.0,
    );
}
