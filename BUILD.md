# BUILD — AES67Bridge

Everything that ships is built from this repository. The only things that are
*not* in the repository are (a) the Android SDK/NDK and a Rust toolchain and
(b) the stock Amlogic HAL blob, which belongs to the TV firmware and is pulled
from the device instead of being redistributed.

| Artifact | Source in repo | Output |
| --- | --- | --- |
| `aes67-daemon` (armv7) | `daemon-rs/` (+ tracked `daemon-rs/vendor/nsp_aes67`, `dolby-pipeline/`) | `daemon-rs/target/armv7-linux-androideabi/release/` |
| `audio.primary.amlogic.so` (HAL tee proxy) | `device/haltee-proxy/{haltee.c,symmap.c}` | `device/haltee-proxy/out/audio.primary.amlogic.so` |
| `dev.aes67bridge.tv` (Android TV app) | `app-tv/` | `app-tv/app/build/outputs/apk/` |

The legacy C FIFO→SRC→RTP sender (`device/daemon/`, `engine=legacy`) and the old
Java console app (`app/`) were removed in 0.2.0; the Rust daemon is the only engine.

## 0. Prerequisites

- Rust (stable) with the `armv7-linux-androideabi` target:
  `rustup target add armv7-linux-androideabi`
- Android NDK >= 27 (clang + sysroot). The daemon linker is configured in
  `daemon-rs/.cargo/config.toml`; edit that file if your NDK lives elsewhere.
  CI overrides it with `CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER` + `RUSTFLAGS`.
- Android SDK platform 34 + build-tools 34, JDK 17, Gradle 8.11.1 (no wrapper is
  committed; use the system `gradle` or `gradle/actions/setup-gradle` in CI).
- `adb` and a rooted Zidoo Z9X 8K for deployment.

## 1. Rust daemon (armv7)

```powershell
cd daemon-rs
cargo test                                   # host unit + integration tests
cargo build --release --target armv7-linux-androideabi --bins
```

The x86_64 host binaries (`aes67-feed`, `aes67-recv`, `aes67-compliance`,
`aes67-dump-src`, `aes67-ptp-master`) come from the same crate.
`aes67-daemon --help` lists the CLI; `daemon.conf` keys are documented in
`daemon-rs/src/config.rs`.

## 2. HAL tee proxy (armv7 C)

Windows:

```powershell
cd device\haltee-proxy
powershell -ExecutionPolicy Bypass -File build.ps1
```

Linux/macOS/CI: `device/haltee-proxy/build.sh` (honours `ANDROID_NDK_HOME` /
`ANDROID_NDK_ROOT` / `ANDROID_HOME`). For the 2026-11-25 deployed proxy the
Windows rebuild is byte-identical: `69e25abad4af7cbebdaafbe3ff37526e` (75,324 B).

## 2.1 Resampler (44.1 kHz input)

`daemon.conf resampler=` selects the 44.1k→48k converter: `rubato` (default, sinc)
or `c-poly` (the C daemon's polyphase FIR, kept for A/B).

Verification tools:
- `aes67-dump-src in.raw out.raw 2 44100 rubato|c-poly` — offline converter check
  (raw in = interleaved S16 LE; out = 24-bit big-endian payload).
- `aes67-daemon --dump-pcm /path` — writes the exact PCM handed to the session
  (post-resampler, pre-packetizer) as 24-bit **big-endian**, same as the RTP payload.

Note on measurement: AES67 L24 payloads are network order (**big-endian** 3-byte
samples); WAV files are little-endian. Parsing one as the other turns a clean tone
into broadband "white noise" (zcr ≈ 0.5, tone bins collapse) — a common false
positive when comparing captures.

## 2.2 SMPTE ST 2110-30 / ST 2059-2 alignment (0.2.6)

The RTP/SDP layer is the AES67 subset that ST 2110-30 constrains; 0.2.6 adds
the missing ST 2110-30 profile pieces:

- `daemon.conf ptp_profile=aes67|st2059-2` (GUI: 设置 → 时钟源 → PTP Profile).
  - `aes67`: AES67 media profile semantics, default domain 0.
  - `st2059-2`: default domain **127**, announceReceiptTimeout 3; the follower
    accepts and diagnoses the ST 2059-2 announce (1 s) / Sync (125 ms) cadence
    ranges and now supports **one-step and two-step** leaders (ST 2059-2 sec 6.6).
  - An explicit `ptp_domain=` always wins over the profile default. SDP
    `a=clock-domain:PTPv2 <domain>` and
    `a=ts-refclk:ptp=IEEE1588-2008:<GMID>:<domain>` follow it.
- `a=fmtp:<pt> channel-order=SMPTE2110.(...)` is derived from each flow's
  channel labels (greedy ST/51/71 match, remaining runs as `U<nn>`):

  | layout (ch) | one flow | standard multi-flow packing (>8 ch) |
  | --- | --- | --- |
  | 2.0 (2) | `(ST)` | – |
  | 4.1.2 (7) | `(ST,U05)` | – |
  | 5.1 (6) | `(51)` | – |
  | 5.1.2 (8) | `(51,U02)` | – |
  | 7.1 (8) | `(71)` | – |
  | 7.1.2 (10) | `(71,U02)` | flow0 `(71)` + flow1 `(U02)` |
  | 5.1.4 (10) | `(51,U04)` | flow0 `(51,U02)` + flow1 `(U02)` |
  | 7.1.4 (12) | `(71,U04)` | flow0 `(71)` + flow1 `(U04)` |
  | 9.1.6 (16) | `(71,U08)` | flow0 `(71)` + flow1 `(U08)` |

  Standard AES67 packing caps a flow at 8 channels, so >8-channel layouts are
  described by several independent SDPs/SAP sessions (the known multi-flow
  merge limitation); every flow still declares its own correct channel-order.
- **Level B (125 µs) is experimental, not a supported product mode**
  (decision 2026-11-26). The wire format is implemented (`ptime_us=125`,
  6 samples/packet, `a=ptime:0.125`), but on the Z9X/Android platform it needs
  a busy-spin pacer and still loses ~0.34 % of slots (measured; sleep-based
  pacing drops ~38 % because nanosleep wake lateness p99 is 1.37 ms against a
  125 µs slot). The HAL tee + decode path would be worse. Supported and
  recommended: **1 ms / Level A**. Short-packet-time pacing work stays in the
  tree behind the experimental switch; UDP output retries transient EAGAIN and
  raises SO_SNDBUF for that case.

Verification helpers:

- `aes67-ptp-master --interface IP --follower IP [--domain 127]`
  (`--event-port 1319 --general-port 1320 --follower-event-port 2319
  --follower-general-port 2320`, `--one-step`, `--seconds N`): a test leader
  (Announce/Sync/FollowUp + Delay_Resp) for verifying the follower against
  ST 2059-2 values without a broadcast grandmaster. Not part of the product.
- The daemon has matching hidden test knobs
  `--ptp-event-port/--ptp-general-port/--ptp-local-event-port/--ptp-local-general-port`
  so an isolated instance can coexist with the production daemon (which owns
  319/320).
- `aes67-recv --json/--raw/--arrival-log` verifies the 125 µs wire format
  (payload = ch × samples × width, timestamp step = samples per packet,
  `ptime:0.125` in SDP).
- `aes67-reorder --in GROUP:PORT --out ADDR:PORT [--depth 43] [--every-sec 10] [--once]`
  forwards an RTP flow while delivering ONE packet `--depth` slots late — a
  deterministic "sequence went backwards by N" injection for receiver tests.
  `tc netem reorder` is probabilistic, so it cannot answer "did you absorb
  exactly 43 packets?"; this can, and it is the same N every time.
  `aes67-reorder --selftest [--depth N]` proves the delivery order without any
  sockets (also covered by `cargo test --bin aes67-reorder`).
  A receiver can also run both ends itself: `--in 239.69.67.1:5004 --out
  239.69.67.9:5004 --once` and point the receiver at the second group.

See `HANDOFF/20261125-aes67-auto-router-ui/` §18 and
`evidence/st2110-30-ptp-profile-levelb.txt` for the measured results.

## 3. Android TV app

The app bundles runtime blobs as assets. Neither the proxy nor the stock HAL is
committed:

| Asset | How to produce it |
| --- | --- |
| `audio.primary.amlogic.so` | build with `device/haltee-proxy/build.ps1` (`prepare-assets.ps1`) |
| `audio.primary.amlogic.so.orig` (stock HAL backup) | optional: `adb pull /vendor/lib/hw/audio.primary.amlogic.so` from *your own* device. Release APKs omit it; `bootstrap.sh` provisions it from the device on first run. |

```powershell
cd app-tv
powershell -ExecutionPolicy Bypass -File prepare-assets.ps1 -Device <ip>:5555
gradle assembleDebug
adb -s <ip>:5555 install -r app\build\outputs\apk\debug\app-debug.apk
```

## 4. Deploy

Short version: install the APK, then start the bridge from the TV UI (or let the
boot hook run `start.sh`). `start.sh` copies the app-private assets into
`/data/aes67bridge/stage/`, `bootstrap.sh` builds the tmpfs overlay, copies the
proxy over `/vendor/lib/hw`, provisions the stock HAL backup when needed, and
(re)starts the Rust daemon. Runtime files live in `/data/aes67bridge/`.

## 5. CI / CD / auto-update

- `.github/workflows/ci.yml`: Rust tests, armv7 daemon + proxy builds, APK build.
- `.github/workflows/release.yml`: on tag `v*` builds the same artifacts,
  writes `release/latest.json` (versionCode/versionName/url/sha256 for APK and
  daemon), publishes a GitHub Release and commits `latest.json` back to `main`.
- The TV app has a manual "检查更新 / 更新 vX" button on the home screen (auto-install is **off by default**; "check on start" only notifies). It checks `https://raw.githubusercontent.com/ModerRAS/AES67Bridge/main/release/latest.json`
  (fixed path, no GitHub API rate limit), verifies SHA256 and installs APK + daemon
  through the firmware's root command bridge (`zidoo.root.cmd2` + `zd_root_cmd.sh`).

## 6. Reproducibility notes (measured 2026-11-25)

- HAL proxy: rebuilding `haltee.c` + `symmap.c` with `build.ps1` is
  **byte-identical** to the library deployed on the device —
  `69e25abad4af7cbebdaafbe3ff37526e`, 75,324 B.
- Rust daemon: the same tree, same flags, same checkout path builds to the same
  md5 (`44C83EA9727080697E97CFC76481762C` for 0.1.0/70abbf6), so the build is
  deterministic *for a fixed path*. It is **not** path-independent: the compiler
  embeds absolute source paths, so moving the checkout changes the output.
  CI builds therefore do not reproduce desktop md5s; compare behaviour or compare
  rebuilds from the same directory layout.
