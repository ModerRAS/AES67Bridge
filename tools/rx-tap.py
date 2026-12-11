#!/usr/bin/env python3
"""Measure how a real socket sees an AES67 stream arrive.

Why this exists: a packet capture on the wire and the application's own
socket can disagree, and when they do the capture is usually the thing that
is wrong -- a mirror port queues, a busy RT thread starves NAPI and the
ring is drained in one batch, and the capture then shows "the gate held
eleven packets for 48 ms" while every socket on the network received them
on time. This prints the arrival distribution a socket actually saw, which
is the number that decides whether a receiver can stay fed.

Usage, on any box on the same layer 2 as the stream (Linux or Windows):

    python3 rx-tap.py                      # 300 s on 239.69.67.1:5004
    python3 rx-tap.py 60                   # 60 s
    python3 rx-tap.py 60 239.69.67.1 5004  # explicit group and port
    python3 rx-tap.py 300 239.69.67.1 5004 --csv arrivals.csv

--csv writes "mono_ns,seq" per packet so the arrivals can be matched against
the sender's own log by RTP sequence number, which needs no clock
synchronisation between the two machines.

The port is shared with any other listener through SO_REUSEADDR, so a
running AES67 receiver does not have to be stopped.
"""
import socket
import struct
import sys
import time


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
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8 * 1024 * 1024)
    sock.bind(("", port))
    mreq = struct.pack("4s4s", socket.inet_aton(group), socket.inet_aton("0.0.0.0"))
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, mreq)
    sock.settimeout(0.5)

    times = []
    seqs = []
    t0 = time.perf_counter_ns()
    deadline = t0 + int(secs * 1e9)
    recv = sock.recvfrom
    clock = time.perf_counter_ns

    while True:
        now = clock()
        if now >= deadline:
            break
        try:
            data = recv(2048)[0]
        except socket.timeout:
            continue
        t = clock() - t0
        if len(data) >= 12:
            times.append(t)
            seqs.append(struct.unpack("!H", data[2:4])[0])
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
    q = lambda p: ordered[int((len(ordered) - 1) * p)]
    print("gap p50=%.0fus p90=%.0f p99=%.0f p999=%.0f max=%.0fus"
          % (q(0.5), q(0.9), q(0.99), q(0.999), ordered[-1]))
    for ms in (4, 8, 15, 30, 40):
        print("  gaps > %2d ms: %d" % (ms, sum(1 for g in gaps if g > ms * 1000)))

    # A gap followed by a burst is either a gate on the wire or this process
    # being descheduled. A gap followed by one packet at a time is plain
    # jitter. Only the first can starve a receiver.
    shown = 0
    for i in range(1, n):
        if gaps[i - 1] > 8000 and shown < 12:
            shown += 1
            end = times[i] + 2_000_000
            burst = sum(1 for t in times[i:] if t <= end)
            print("  %8.1f ms before seq=%d at t=%.2fs; next 2 ms holds %d packets"
                  % (gaps[i - 1] / 1000.0, seqs[i - 1], times[i - 1] / 1e9, burst))

    if csv_path:
        with open(csv_path, "w", encoding="utf-8") as handle:
            handle.write("mono_ns,seq\n")
            for t, s in zip(times, seqs):
                handle.write("%d,%d\n" % (t, s))
        print("wrote %s (%d rows)" % (csv_path, n))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
