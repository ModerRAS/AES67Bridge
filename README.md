# AES67Bridge

Zidoo Z9X 8K → AES67 音频桥（研究项目，源码 only）。

- 采样率转换：默认 `resampler=rubato`（sinc，44.1k→48k live 路径 2026-11-26 实测干净：重采样器输出与线上 RTP 载荷音调 SNR ≈200 dB）；`resampler=c-poly`（C daemon 的 160 相 × 287 抽头 Q30 多相 FIR）保留做 A/B。
- `app-tv/`：Android TV 控制台（Kotlin + Compose for TV，`dev.aes67bridge.tv`）：GUI 启动/停止、AES67 参数、布局/延迟/时钟设置、状态与电平。
- `daemon-rs/`：root 侧 Rust 守护（HAL tee bits → TrueHD/EAC3 解码 → ROAR 渲染 → AES67 组播，L24/PT97，支持 8+4 双流）。运行行为：
  - `decode=auto`（默认）是真正的双源路由器：同时探测 `live.bits`（压缩码流，优先）和 `live.pcm`（已解码 PCM），电影走 TrueHD/Atmos 对象渲染，音乐 PCM 按配置布局渲染（2.0/5.1/7.1 等经 ROAR；2.0 也可渲染到 5.1.2 目标布局，未上混的声道保持静音）。**0.4.0 起 RTP 会话常驻**：源切换只切换输入、复用同一会话与已锁定的 PTP（实测 idle→PCM ≈0.11 s、idle→bits ≈0.19 s；旧逻辑每次切源要 stop/重建会话并重锁 PTP，桥内空档实测 ≈2 s），只有通道数/线格式真的变化才重建；没有源时继续发静音 RTP，SAP/SDP 全程连续。
  - 输出电平旋钮：`gain_db`（统一增益，作用在 limiter 前，负值留余量）与 `limiter_db`（ROAR 峰值限幅上限，默认 −1 dBFS）；两者都可在 GUI 设置里改，status 里能看到 `bits.out_peak`/`bits.limited`/`bits.dialnorm_db`。
  - `pt`（RTP 动态 Payload Type，默认随编码：L24=97 / L16=96）可在 GUI「输出」页设置；`sap=1`（默认开）向 224.2.127.254:9875 周期公告 SDP（AES67 发现），GUI 设置会写全配置，不会再丢键。
  - **0.4.6**：新增可选 RTP 双发冗余（`dup_us`，默认 0=关闭；写 `daemon.conf` 启用，GUI 会原样保留该键但暂无开关）。每个 RTP 包按网格发出后，间隔 `dup_us` 微秒再发一份**字节完全相同**的副本（同 SSRC、同 seq、同时间戳、同 payload）；环境变量 `AES67_DUP_US` 可临时覆盖。用途是掩盖链路上 0.1–0.2% 的单包偶发丢失：实测 1 ms ptime + `dup_us=500` 时，本机接收端 30 s / 30,001 个 seq **零缺失**（双发前同一时段 0.1–0.2%），khaen rt-host 120 s 收 240,450 包、`lost_sequence`/`late`/`reanchors`/`underruns` 全部 +0，迟到的第二份由 write-behind 吸收（乱序深度 2 包）。代价是包率与带宽翻倍（2ch L24 1 ms：2.7 → 5.4 Mbit/s）。**注意**：这是重复数据报，不是 RFC 7198（RED 冗余 payload，单 SSRC），也不是 ST 2022-7（双路径双流），SDP 不变；它只救单包丢失，对连续突发丢包无效，且未与其他厂商接收端做过互操作验证。
  - **0.4.5**：修 pacer 提前量不足，并让接收端能精确对齐事件。① **`LEAD_NS_MAX` 1 ms → 2 ms**：本机唤醒抖动 p99 = 1.3 ms，而提前量上限只有 1 ms，等于"大部分晚醒都在提前量之外、包是过期之后才发"。实测典型晚发量从 **1.16–1.71 ms 压到 0.03–0.71 ms**（接收端 `late` 同步从 +18/min 降到 +12/min）。**不增加播放延迟**——播放时刻由 RTP 时间戳决定，提前发送只是把"到达→播放"窗口做大 1 ms。② `BURST` 日志补 `seq` / `rtp_ts` / 单批 `wake_us`：两个盒子实测钟差 ~55 ms，比待判效应（事件发生在批次后几毫秒）大一个数量级，所以逐事件因果**改用序号对齐**——接收端拿自己的 `seq` 与批次区间 `[seq, seq+slots-1]` 比对即可，与时钟无关；跨会话用 `rtp_ts`。③ 已排除的三条尾因：C-state（关掉 700 µs 退出的 cpu-sleep 无变化）、绑核（最闲/最忙核都无改善）、timer slack（daemon 线程 1 ns）——剩余 7–13 ms 偶发停顿来自未知调度停顿，应用层调不动，接收端应按分布留余量。实测到达偏差：p50 312 µs / p90 775 µs / 8 分钟内一次 7.4 ms / 长样本 p99 ≈ 10.2 ms。
  - **0.4.4**：把"够用的默认值"和"看得见的证据"补齐。① **出厂 ptime 默认改成 2 ms**：本机 pacer 的唤醒抖动 p99 ≈1.3 ms，比 1 ms 槽还长，1 ms 永远无法稳定收敛（实测持续欠载）；此前重装/重新配网会把它打回 1 ms，导致"明明调好了过一阵又欠载"。设备脚本（`bootstrap.sh`/`apply-config.sh`/`restart.sh`）与 GUI 默认值统一为 2000，**1 ms 仍可在 GUI 里选**（ST 2110-30 Level A 场景）。② `STAT` 新增 `bursts`（单次唤醒需发多个包的次数）与 `max_burst_slots`（最大批次包数）。③ 新增 `BURST unix_ms=… up_ms=… slots=… caught_up=… wake_late_us=… [idle=1]` 日志：pacer 把批次墙钟存进计数器、由 1 s 状态循环打印（RT 线程不做文件 I/O），空闲期也打印——这样接收端可以用自己的毫秒墙钟逐事件对齐，判断"重锚是否由发送端突发引起"。实测（2 ms、190 s）：约 5 次/分，多为 2 包，7 ms 晚醒时 4 包，会话初起时曾出现 7 包。**8 ms 量级晚醒与 ptime 无关**（4 ms 下仍出现 8031 µs），故 4 ms 并不能消除突发，只把同样晚醒换算成更少包数；4 ms 仍保留为「低压力/省 CPU」选项。
  - **0.4.3**：修升级路径上"新 tee 装不进去"。`bootstrap.sh` 用"临时文件 + `rename()`"把新 tee 发布到 `/vendor/lib/hw`，但这块厂商 overlay 对**尚未 copy-up 的合并视图 dentry** 做 rename 会返回 `ESTALE`（`Stale NFS file handle`），旧代码把这次失败当成功吞掉 → 整个 boot 周期里 HAL 加载的都是上一版 tee，这就是"手推的新 tee 过一会儿又变回旧的"的根因之一。现在 rename 失败会明确记录，并改成**停 HAL → 卸载/重挂 overlay → 起 HAL**，让合并视图重新指向 upper 里的新文件；这条路不重写 HAL 已 mmap 的 inode，绕开 0.2.9 修过的 SIGBUS 坑。设备实测：stop/umount/mount/start 之后 `md5sum /vendor/lib/hw/audio.primary.amlogic.so` 立刻变成新值、tee 日志重新出现 `OPEN idx=` / `WRAP idx=`。
  - **0.4.2**：修三处"链路看着还在、其实已经断了"的问题。① **HAL tee 流表泄漏**：旧 tee 为每个 `adev_open_output_stream_new` 分配槽位、流关闭时不回收，而 Android 音频策略在每个播放窗口会开十几个探测流（AC3 32k / DTS 44.1k / PCM 48k × DIRECT / COMPRESS_OFFLOAD / HW_AV_SYNC / MMAP_NOIRQ），24 个槽很快占满 → 之后 `WRAP-FAIL table full`，新流不再经过 tee → 设备有声、桥上没声。现在每 5 s 回收空闲槽（空闲 >5 s 视为死流）、表满时按 LRU 淘汰，且 `haltee_write` 找不到原写函数时不再返回 `-EINVAL`（旧逻辑会让 HAL 把写入当错误、把流踢掉），改为计数后照常放行。② **tee 日志写不进去**：`/data/aes67bridge/logs` 被 `bootstrap.sh` / `apply-config.sh` / `restart.sh` 反复改回 `root:root 0700`，而 tee 跑在 audioserver 里（uid audioserver, gid audio）写 `haltee.log`，日志被静默吞掉；三个脚本统一改为 `root:audio 0770`。③ **发送端可观测性**：`STAT` 新增 `ts_backward` / `ts_jump_max_us` / `seq_backward` / `grid_rearms` / `ptp_relocks`——相邻包的时间戳与序号只应 +1 或 +N（跳槽），一旦回退就是发送端 bug；接收端报"序号连续、时间戳跳 22 ms"那类现象时这几个计数器能直接定性（2026-12-12 联调：对方看到的 −43 包后退最终定位为接收侧 NIC/NAPI 成批重排，本端 120 s / 119,205 包全程 `ts_backward=0 seq_backward=0`）。另：`start.sh` 跟随固件升级刷新 vendor HAL 备份（0.4.1 之后合入，本次一起发）。
  - **0.4.1**：修 1 ms 包节奏的"成簇发送"。Z9X 上发送线程的定时唤醒误差 p99 ≈0.9 ms，旧逻辑在醒晚了时会把两三个包背靠背补发；接收端抖动缓冲很小时，这种突发正是欠载来源。现在：每个包最多提前一个包时长发出、追赶批次在时隙内均匀铺开、等待分段唤醒、pacer 线程优先级高于 FIFO 读线程（实测"1 ms 内 3 个包"从 4171 次/分降到 ≈10 次/分，突发对从 15% 降到 ≈6.7%，最大包间隔 4.56→4.25 ms，CPU 不变）。`STAT` 新增 `caught_up`/`dropped_slots`/`wake_late_p99_us`/`wake_late_max_us`，唤醒抖动超过 1/4 包时长时打一条 WARN 建议改用 2/4 ms。**注意：1 ms 在这台机器上仍有 ≈0.5–1 ms 唤醒抖动**（呈 4 ms 周期，与其他线程/电源状态相关），要求严格均匀包间隔的接收端请用 2/4 ms。
  - **0.4.0**：新增 AES67 2 ms / 4 ms 包时长（设置页「2ms·AES67」「4ms·省CPU」）。48 kHz L24 2ch 在 4 ms 下是 192 samples/包（1152 B）、250 pkt/s；实测发送线程 CPU 从 1 ms 的 ≈15% 单核降到 ≈7.5–8%（p99 唤醒误差 0.1–0.13 ms、0 丢 slot），多声道按 1440 B 载荷预算自动拆更多 RTP flow。**2/4 ms 仅 AES67**（ST 2110-30 只允许 1 ms/125 µs），接收端必须支持对应 ptime；默认仍是 1 ms。常驻会话改造见上（切源不再重锁 PTP）。
  - **0.3.0**：clean-runtime 重构——运行时目录 `/data/aes67bridge` 改挂 tmpfs（重启即清、开机从 App 私有目录重铺），持久层收进 App 私有目录 `/data/user/0/dev.aes67bridge.tv/files`，boot hook 移到 FBE 安全的 `/data/aes67bridge.persist/boot`。设置页新增「装机」：一键安装/修复开机自启、一键开启/关闭无线 ADB；补齐启动自愈（运行时未 running 时打开 App 自动重铺）。
  - **0.2.9**：修复热更新时直接覆盖 HAL 正在 mmap 的 `.so` 会让 HAL 进程 SIGBUS/SIGSEGV 崩溃的问题——改为临时文件 + rename 原子替换；内容不变时完全不碰文件，只有内容变化才重启 HAL。
- **0.2.8**：应用内热更新修复——HAL 代理升级时改为通过 overlay 的合并路径发布，内容变化才重启 HAL（此前直接写 upper 在被挂载的 overlay 下不会刷新合并视图，升级后要重启设备才生效）。
- **0.2.7**：修复多声道目标布局下偶发的爆音/白噪声（HAL tee FIFO 整帧原子写 + 换流边界排空/重开 + daemon 侧排空/重同步）；live.pcm 新增系统混音回退，第三方应用（ExoPlayer/Kodi/浏览器等）的 PCM 声音也能进 AES67（DIRECT 优先，可关）。
- **SMPTE ST 2110-30 对齐（0.2.6）**：PTP profile 可选 `aes67`（media profile，domain 0）或 `st2059-2`（ST 2059-2，默认 domain 127，announce 1 s / sync 125 ms 参数，支持 one-step 与 two-step Sync）；SDP 的 `clock-domain`/`ts-refclk:ptp=IEEE1588-2008:<GMID>:<domain>`/`mediaclk:direct=0` 自动跟随；多声道 `channel-order` 按 SMPTE2110 约定生成：2.0→(ST)、4.1.2→(ST,U05)、5.1→(51)、5.1.2→(51,U02)、7.1→(71)、7.1.2→(71,U02)、5.1.4→(51,U04)、7.1.4→(71,U04)、9.1.6→(71,U08)。**正式支持的水平是 1 ms（Level A）**；125 µs（Level B）实测在本机需自旋占一个核且仍有约 0.3% 丢包，仅作实验开关，不用于生产（设置页标注「实验」）。0.4.0 另提供 2 ms（AES67 附加档）与 4 ms（AES67-2023 Table 2）：两者都不是 ST 2110-30 合规档，4 ms 时 8ch L24 会按 1440 B 预算拆成 4 条 flow（端口 +2 递增）。
- `dolby-pipeline/`：TrueHD/EAC3 解析解码 + 对象渲染管线（vendored truehd/eac3/oamd/roar）。
- `device/haltee-proxy/`：vendor audio HAL 代理 `.so`（tmpfs overlay，不修改物理分区）。**FIFO 帧对齐契约**：代理只按整帧写 `live.pcm`（每块 ≤PIPE_BUF 的原子写），FIFO 满时只丢整帧；换播放流时先排空 FIFO 里的旧字节、关闭再重开 writer（daemon 看到 EOF 丢弃半帧），并且先更新 `live.meta` 再写新流第一个字节。daemon 侧在会话/格式重建时主动排空 FIFO、20 ms 轮询 meta、数据断档 100 ms 后丢弃半帧。两侧合起来保证"帧长切换/丢帧"后字节流不会错位——错位会让 24-bit PCM 被当成移位后的字节解码，听感就是持续爆音/白噪声。另外 `live.pcm` 默认优先导出 DIRECT 流（官方播放器/位精确），DIRECT 静默 ≥200 ms 时回退到 PRIMARY 系统混音输出，因此第三方应用（ExoPlayer/Kodi/浏览器等）的 PCM 声音也会进 AES67——代价是混音流包含系统提示音、最多立体声、并且跟随 Android 系统音量（不再是位精确）；创建空文件 `/data/aes67bridge/live.mixer.disable` 可关闭回退、恢复只抓 DIRECT。
- `device/boot-hook/`：开机自启钩子（0.3.0 起安装在 `/data/aes67bridge.persist/boot`）。本固件 boot 时把所有第三方 App 置 `stopped=true`（收不到 `BOOT_COMPLETED`），因此自启走厂商 root 属性桥：`persistent_properties` 中预置 `zidoo.root.cmd2=/data/aes67bridge/boot/trigger.sh`，开机由 `zd_root_cmd.sh` 以 root 执行 trigger → `aes67boot.sh`（重建 ext4 trigger、挂 tmpfs、等 FBE 解锁、执行 App 私有目录的 `start.sh`）。App 设置页「装机」可在不需要 ADB 的情况下安装/修复；`device/boot-hook/install.ps1` 保留给开发/批量部署。
- `ravenna-discovery/`：RAVENNA/mDNS 探索（暂停）。

构建见 [BUILD.md](BUILD.md)：daemon（cargo armv7）、HAL 代理（`device/haltee-proxy/build.ps1`，自动找 NDK）、TV App（Gradle；代理与 daemon 由仓库源码构建，原厂 HAL 备份由设备自行 provision，不入库）。CI/CD 见 `.github/workflows/`：push 构建测试，tag `v*` 自动发布 Release（APK + daemon + SHA256），TV App 内置自动更新（读 `release/latest.json`）。

运行时分三层（0.3.0+）：

- **持久层**：App 私有目录 `/data/user/0/dev.aes67bridge.tv/files` —— 脚本/tee 资产、`daemon.conf`（GUI 唯一真源）、`aes67-daemon`、`tools/`、`media/`；
- **FBE 安全的小持久目录**：`/data/aes67bridge.persist/boot/` —— 开机钩子（trigger / aes67boot.sh / 属性片段）与启动日志，解锁前也能执行；
- **运行层**：`/data/aes67bridge`（启用后是 tmpfs，`size=64m`）—— `live.pcm`/`live.bits`、meta、SDP、`status.json`、`logs/`、`stage/`、`ovl/`、daemon 运行副本；重启即清空，开机由 App 私有目录重新铺。未启用时保持 0.2.x 的 ext4 布局，可平滑升级/回退。

## 给其他 Z9X 8K 用户安装（0.3.0+）

> **安全声明（重要）**：本项目的安装与自启依赖芝杜原厂固件自带的 root 属性后门（`zidoo_daemon` 每秒轮询 `zidoo.root.cmd*` 并以 root 执行命令）；App 内「开启无线 ADB」还会打开厂商 ADB 门闩（`persist.zidoo.test.dc/dc1`）并重启 adbd。也就是说：**点这个按钮等于把设备变成可被局域网内 root 控制的机器**；再叠加本机默认开放的 `:18888`（无鉴权装 APK）、`:9529`、`:139/445`、`:5555`，只应使用在你自己的受控设备与可信网络中。不用时请关闭 ADB，或在路由器上隔离这些端口。本项目不刷机、不改 `/system`、不碰 OTA 验签。

1. **装 APK**（任选）：芝杜 Web Install（`http://<盒子IP>:18888/` 上传 APK）／U 盘 + 文件管理器／`adb install -r AES67Bridge-x.y.z.apk`。
2. **装开机自启**（不需要 ADB）：打开 App → 设置 → **装机** → 「安装/修复开机自启」。它会把启动钩子写进 `/data/aes67bridge.persist/boot`，并把运行时目录切到内存盘（重启后生效）；App 私有目录是唯一持久层。
3. **（可选，仅开发者）开启无线 ADB**：同一页面点「开启（会 root）」并确认。之后在电脑上 `adb connect <盒子IP>:5555`、`adb root`，`adb shell id` 应为 `uid=0`。若固件要求主机授权，可把电脑 `%USERPROFILE%\.android\adbkey.pub` 的一行内容放进 App 私有目录的 `adb_pubkey.txt` 后再点一次；不用时在同一页面关闭。
4. **重启盒子**验证：`/data/aes67bridge` 已挂 tmpfs、daemon 已启动、AES67 有流；「装机」页可查看最近一次操作结果（`filesDir/tool-result.txt`）。

**ADB 门闩（offline 根因）**：原厂 adbd 被 patch，`persist.zidoo.test.dc`/`dc1` 默认 0 时 5555 只 LISTEN、不回握手（表现为 adb offline）。App 走原厂 root 桥把它置 1。另有官方隐藏开关：系统设置某条目 5 秒内连按 MENU（键码 82）6 次（反编译 `com.android.quick.settings`）；本项目不依赖该隐藏开关，仅作备用说明。

**升级 / 回滚**：App 内更新保留 filesDir 持久层；回滚原厂 HAL 用设置页「回滚原厂 HAL」或 `rollback.sh`。0.2.x 升 0.3.0 时「安装自启」会自动把旧运行时的 daemon/tools/media 迁移进 App 私有目录；旧 ext4 目录保留（卸掉 tmpfs 即可见），不影响回退。

## 发布与自动更新

- **CI**（`.github/workflows/ci.yml`）：push/PR 时跑 Rust 测试 + armv7 daemon 构建 + Android APK 构建。
- **CD**（`.github/workflows/release.yml`）：推 `v*` tag 时自动构建 daemon/代理/APK，生成 SHA256 与 `release/latest.json`，发布 GitHub Release 并把 `latest.json` 提交回 `main`。
- **更新（手动按钮）**：主界面有「检查更新 / 更新 vX」按钮，默认**不会**遇到新版就自动安装；设置页可开「启动检查」（默认开，只提示）和「自动安装」（默认关）。检查 `https://raw.githubusercontent.com/ModerRAS/AES67Bridge/main/release/latest.json`（固定路径 JSON，不走 GitHub API 限额），下载后校验 SHA256；芝杜有 root，APK 与 daemon 二进制都通过固件的 root 命令桥静默安装并重启，无需人工点装。

## License

本项目采用 **GNU General Public License v3.0**（GPL-3.0）开源，全文见 [LICENSE](LICENSE)。

Vendored 第三方组件保留其原始许可证：

- `dolby-pipeline/vendor/truehd`、`dolby-pipeline/vendor/eac3`、`dolby-pipeline/vendor/oamd` — Apache-2.0
- `dolby-pipeline/vendor/roar` — BSD-3-Clause-Clear + Alliance for Open Media Patent License 1.0
- `daemon-rs/vendor/nsp_aes67` — Apache-2.0（来自 NativeSpatialPipe 的 AES67 模块，上游提交与本地补丁见 `PATCHES.md`，许可证全文见该目录 `LICENSE`/`NOTICE`）

以上均与 GPL-3.0 兼容。

仓库不包含 Zidoo 固件自带的专有二进制（Amlogic HAL `audio.primary.amlogic.so` 原厂库等）；构建 App 时从自己的设备 `adb pull`，见 [BUILD.md](BUILD.md)。

## 发现与接入（AES67 / RAVENNA 控制器）

- **SAP**：守护运行期间持续向 `224.2.127.254:9875` 公告 SDP（RFC 2974：IPv4 announce/delete、TTL 255、删除包只带 `o=` 行、每个 RTP flow 一个会话）。空闲时也会保持一条**静音 RTP 流**，所以控制器（如 aes67-linux-daemon 的 SAP 浏览）随时能发现并配置本源，不必等音乐/电影开播。
- **HTTP SDP 拉取**：`http://<设备IP>:8080/aes67.sdp`（`daemon.conf http_port=8080`，`0` 关闭）。不支持 SAP 的控制器可以直接拉这份 SDP 配置 Sink。
- 已知限制：输出超过 8ch 时守护按 flow 拆流，每个 flow 目前是独立的 SAP 会话；严格 AES67 多流应在一个 SDP 里用多个 `m=` 段描述（后续合并）。