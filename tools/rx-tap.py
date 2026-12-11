#!/usr/bin/env python3
"""Measure how an AES67 stream really arrives, two ways.

Inter-arrival gaps and per-packet lateness answer different questions, and
using the wrong one hides the fault:

  * a gap between neighbours only grows when the whole stream stops, so it
    stays around one ptime whenever the path merely holds back a subset of
    packets and releases them in a batch;
  * lateness -- arrival minus the instant the RTP timestamp says it should
    have arrived -- shows that batch release immediately.

A capture and a socket can also disagree. This prints both, from a socket,
which is what a receiver actually experiences.

Usage, on any host on the same layer 2 as the stream:

    python3 rx-tap.py                             # 300 s, 239.69.67.1:5004
    python3 rx-tap.py 60
    python3 rx-tap.py 60 239.69.67.1 5004 --csv arrivals.csv

The RTP clock runs at a slightly different rate than the local one: a 46 ppm
difference already tilts a 420 s window by +/-10 ms, enough to fake a tail.
The fit below removes that first, then reports what is left.

--csv writes "mono_ns,seq,rtp_ts" so arrivals can be matched against another
receiver or the sender's log by RTP sequence number, which needs no clock
synchronisation between machines.
"""
import socket
import struct
import sys
import time

RTP_RATE = 48000.0


def percentile(values, p):
    return values[min(len(values) - 1, int((len(values) - 1) * p))]


def report_lateness(times, rtp_ts):
    """Per-packet lateness, after removing the local-vs-RTP clock rate error."""
    per_ns = 1e9 / RTP_RATE
    span_ns = times[-1] - times[0]
    if span_ns < 5e9:
        return
    bin_ns = max(5e9, span_ns / 21.0)
    buckets = {}
    for i, t in enumerate(times):
        key = int(t // bin_ns)
        buckets.setdefault(key, []).append(t - rtp_ts[i] * per_ns)
    points = []
    for key in sorted(buckets):
        column = sorted(buckets[key])
        points.append((key * bin_ns + bin_ns / 2.0, column[len(column) // 2]))
    if len(points) < 3:
        return
    sx = sy = sxx = sxy = 0.0
    for x, y in points:
        sx += x
        sy += y
        sxx += x * x
        sxy += x * y
    n = float(len(points))
    slope = (n * sxy - sx * sy) / (n * sxx - sx * sx)
    offset = (sy - slope * sx) / n
    print("clock rate: %.1f ppm vs the RTP clock (removed before measuring)"
          % (slope * 1e6))

    err = [(t - (rtp_ts[i] * per_ns + offset) / (1.0 - slope)) / 1e6
           for i, t in enumerate(times)]
    ordered = sorted(err)
    print("lateness(ms) p50=%.2f p90=%.2f p99=%.2f p999=%.2f max=%.2f min=%.2f"
          % (percentile(ordered, 0.5), percentile(ordered, 0.9),
             percentile(ordered, 0.99), percentile(ordered, 0.999),
             ordered[-1], ordered[0]))
    for limit in (10, 20, 30, 40):
        print("  late > %2d ms: %d" % (limit, sum(1 for v in err if v > limit)))

    # Consecutive packets that are all late means one release of a batch.
    events = []
    run = []
    for i, value in enumerate(err):
        if value > 15.0:
            run.append(i)
        elif run:
            events.append(run)
            run = []
    if run:
        events.append(run)
    events = [e for e in events if len(e) >= 3]
    seconds = span_ns / 1e9
    print("lateness events (>15 ms, 3+ consecutive packets): %d in %.0f s = %.1f/min"
          % (len(events), seconds, len(events) * 60.0 / seconds))
    if events:
        sizes = sorted(len(e) for e in events)
        peaks = sorted(max(err[i] for i in e) for e in events)
        print("  packets per event p50=%d p90=%d max=%d"
              % (percentile(sizes, 0.5), percentile(sizes, 0.9), sizes[-1]))
        print("  peak lateness  p50=%.1f ms p90=%.1f ms max=%.1f ms"
              % (percentile(peaks, 0.5), percentile(peaks, 0.9), peaks[-1]))
        worst = sorted(events, key=lambda e: -max(err[i] for i in e))[:4]
        for e in worst:
            print("  t=%.2fs n=%d peak=%.1f ms (age of oldest %.1f ms)"
                  % (times[e[0]] / 1e9, len(e), max(err[i] for i in e), err[e[0]]))


def main() -> int:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    csv_path = None
    if "--csv" in sys.argv:
        csv_path = sys.argv[sys.argv.index("--csv") + 1]
        if csv_path in args:
            args.remove(csv_path)

    secs = float(args[0]) if len(args) > 0 else 300.0
    group = args[1] if len(args) > 1 else "239.69.67.1"
    port = int(args[2]) if len(args) > 2 else 5004

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM, socket.IPPROTO_UDP)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 16 * 1024 * 1024)
    sock.bind(("", port))
    sock.setsockopt(
        socket.IPPROTO_IP,
        socket.IP_ADD_MEMBERSHIP,
        struct.pack("4s4s", socket.inet_aton(group), socket.inet_aton("0.0.0.0")),
    )
    sock.settimeout(0.5)

    times = []
    seqs = []
    stamps = []
    recv = sock.recvfrom
    clock = time.perf_counter_ns
    t0 = clock()
    deadline = t0 + int(secs * 1e9)
    while True:
        now = clock()
        if now >= deadline:
            break
        try:
            data = recv(2048)[0]
        except socket.timeout:
            continue
        arrival = clock() - t0
        if len(data) >= 12:
            times.append(arrival)
            seqs.append(struct.unpack("!H", data[2:4])[0])
            stamps.append(struct.unpack("!I", data[4:8])[0])
    sock.close()

    if len(times) < 100:
        print("only %d packets in %.0f s" % (len(times), secs))
        return 1

    n = len(times)
    span = (times[-1] - times[0]) / 1e9
    print("packets=%d span=%.2fs rate=%.1fpps" % (n, span, n / span))

    gaps = [(times[i] - times[i - 1]) / 1000.0 for i in range(1, n)]
    lost = sum(1 for i in range(1, n) if ((seqs[i] - seqs[i - 1]) & 0xFFFF) != 1)
    print("sequence discontinuity: %d (%.3f%% -- losses or reordering)"
          % (lost, lost * 100.0 / n))

    ordered = sorted(gaps)
    print("inter-arrival gap p50=%.0fus p90=%.0f p99=%.0f p999=%.0f max=%.1fms"
          % (percentile(ordered, 0.5), percentile(ordered, 0.9),
             percentile(ordered, 0.99), percentile(ordered, 0.999),
             ordered[-1] / 1000.0))
    for limit in (4, 8, 15, 30):
        print("  gaps > %2d ms: %d" % (limit, sum(1 for g in gaps if g > limit * 1000)))

    print("")
    report_lateness(times, stamps)

    if csv_path:
        with open(csv_path, "w", encoding="utf-8") as handle:
            handle.write("mono_ns,seq,rtp_ts\n")
            for t, s, r in zip(times, seqs, stamps):
                handle.write("%d,%d,%d\n" % (t, s, r))
        print("wrote %s (%d rows)" % (csv_path, n))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
