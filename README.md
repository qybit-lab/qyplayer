# qyplayer

HarmonyOS 7 本地音乐播放器，播放内核为 [QyBit](https://github.com/qybit-lab/qybit)。最低兼容 API 为 **26.0.0**（鸿蒙 7 首个版本即可安装），目标 API 为 **26.0.1**，用 26.0.1 的 DevEco SDK 编译。安装包只面向 **arm64-v8a 手机**。

## 功能

- 选取本地目录或多首歌曲，按文件夹浏览 FLAC、WAV 和 MP3。
- 顺序、随机、单曲重复三种播放模式，支持后台播放、锁屏控制和进度拖动。
- 同目录 UTF-8 同名歌词：轻点封面进入、轻点歌词返回封面，长按一句跳转，可整曲时间校准；歌词同时交给系统播控，锁屏与控制中心支持时可显示。
- 封面取色、PCM 波形和频段分析（Rust 实现），可切换静态显示。
- 曲名下一行显示规格（格式、位深、采样率，以及“直通可用”“空间音频”“星闪”等标记）；轻点查看文件 → 解码 → 输出 → 设备四级链路。
- 无法播放时像 foobar2000 一样弹出提示，写明哪一首、什么原因（文件损坏、格式不支持、设备不支持该采样率等），并继续播下一首；技术细节只进诊断。
- 导出前可预览诊断摘要。摘要排除曲名、歌词、文件路径和原始异常信息。附加系统音频快照需要再次确认，快照可能含设备或会话标识，分享前请检查。

## 播放路径

ArkUI 和系统播控向 Rust 发送命令。Rust 使用固定版本的 QyBit Core 播放调度、自有 FLAC／WAV 解码器和 PCM 打包模块。MP3 由 [qybit-codecs-lite](https://github.com/qybit-lab/qybit-codecs-lite) 的自有纯整数解码器 `qy-codec-mp3` 解码（对照选定 ISO 一致性向量验证），以有损 32 位浮点 PCM 输出：内部全为整数运算，只在最后转换一次，保留超过满幅的重建样本。末尾的 APE、Lyrics3、ID3v1 标签与填充按曲目结束处理；码流中途损坏报错，不跳帧掩盖。应用经系统文件授权打开曲目，由 Node-API 交接独立文件描述符。将来可以替换 `qy_player::TrackSource` 的读取器，继续复用播放和输出链路。上游固定在 qybit 的 tag [v0.2.0](https://github.com/qybit-lab/qybit/tree/v0.2.0)，MP3 解码器固定在 qybit-codecs-lite 的 tag [v0.2.0](https://github.com/qybit-lab/qybit-codecs-lite/tree/v0.2.0)。

OHAudio 正常时延通路按源采样率打开。24 位整数优先用 S24LE，也可精确装入 S32LE。应用拒绝会降低位深或改变采样率的请求。播放器提供系统音量通路，应用侧没有 EQ、数字增益或重采样。应用在建流时请求 EFFECT_NONE 并查询流音效模式，不改变手机全局设置。界面显示文件和解码规格、OHAudio 请求和读回、队列帧数及欠载。设备变化时重新查询流音效、当前格式的直通和低功耗通路支持情况、延迟与空间音频状态。同一条流切换设备时只读取音效，不重新设置。读取失败或返回未知模式时显示“流音效未确认”。“直通可用”仅表示系统报告支持，实际通路和硬件端 Bit-perfect 仍需独立验证。

顺序播放到队尾停止，随机播放按轮打乱，单曲重复保留手动上下首。兼容格式相邻曲目沿用 QyBit 的复用路径。切模式从当前帧重开流，暂停时会等恢复再开。随机换轮和单曲重播也会重开流。进度、LRC 和律动使用估算的播放位置。计算方式是用 Rust 交给 OHAudio 的有效帧，减去按 OHAudio 时间戳推算的仍在系统缓冲中的帧（含蓝牙等路由延迟）。时间戳不可用时沿用上一次的估计。连续复用同一输出流时，应用根据解码器实际读到的尾帧和系统积压的帧数估算换曲时刻，上一首尾音仍在缓冲中时保留其曲名和进度。只有在 EOF 且写完队列后才使用 OHAudio 时间戳等待有效尾帧。时间戳异常时按路由延迟与回调帧数估算保守等待并记录回退次数。MP3 定位由解码器精确完成：只解析帧头到目标前若干帧，再解码这几帧重建比特储备与滤波器状态，输出与从头解码逐样本相同。

FLAC 的完整性由解码器逐帧检查：每帧的帧头 CRC-8 与整帧 CRC-16 不符即报错，损坏在播放到时就会发现。不再计算整曲 MD5：其结果要到整首解码完才有，几乎总显示为“校验中”，额外能发现的只有逐帧校验都通过、整体却不符的极少数情况。A2DP 和 SCO 仅表示传输通路，无法从设备能力确定蓝牙实际编码。API 26 起星闪、助听器等新设备类型默认被报为旧类型（星闪常显示为 SCO），应用启动时声明兼容这些类型以取得真实类型。

歌词可按当前播放进度点按校准，偏移仅在本次选入的曲目上生效，不写入文件。原音律动按播放帧位置选择 PCM 快照，直接绘制波形，并由 Rust 计算频段。分析不依赖系统 DSP 库：缺少可选能力的机型上律动可以降级，播放不受影响。OHAudio 流 ID 与 AudioKit 设备描述符匹配后显示系统输出设备类型。动态效果停在播放页外或后台，支持静态模式，并通过 Accessibility Kit 读取系统减少动画选项。AVSession 的系统播控只配置应用支持的按钮和循环模式。音频焦点中断经 OHAudio 回传，播放状态由 Rust 更新。

## 构建和手机安装

**只想试装**　使用带预编译库的 DevEco ZIP，按照[真机试装说明](docs/phone.md)在电脑上自动签名并运行。未签名 HAP 无法直接安装到普通零售手机。应用包名为 `lab.qybit.player`，版本为 `0.5.3`。详见[需求与验收对照](docs/acceptance.md)。

### 从源码构建

1. 用配套 **26.0.1 SDK** 的 DevEco Studio 打开本目录。选择手机的 **arm64-v8a** 目标。
2. 让 DevEco Studio 的构建进程能找到 `cargo`，并安装交叉目标。

   ```sh
   rustup target add aarch64-unknown-linux-ohos
   ```

3. 在 DevEco Studio 同步工程和配置设备签名，连接手机运行 `entry`。CMake 会调用 Cargo 编译 Rust，再与 OHAudio 和 Node-API 链接成 `libqy.so`（不链接 FAST Kit 等可选库）。首次构建需要取 Cargo 依赖，播放时只读本地文件。

使用“选择目录”扫描用户授权的目录。系统文件选择器和子文件访问由设备文件管理能力决定。若该手机无法授权目录，“选择文件”可以播放选中的 FLAC、WAV、MP3，并匹配一起选中的同名 LRC。

### 命令行构建

已使用 DevEco Command Line Tools 26.0.1.450、SDK 26.0.1.130、Hvigor 6.26.22、ohpm 26.0.1.220 和 Rust 1.100.1。在 DevEco 终端或已配置 SDK、JDK、Node 和 Cargo 的终端中，从仓库根目录执行以下命令。

```sh
ohpm install
hvigorw --mode module -p module=entry@default -p product=default -p buildMode=debug assembleHap --no-daemon
python3 tools/phone_project.py QyBit-DevEco.zip
```

完整工程输出 `entry/build/default/outputs/default/entry-default-unsigned.hap`。最后一步检查 API、设备和 ELF 架构，将 HAP 中的原生库复制到独立工程的 `entry/libs/arm64-v8a`。仅更改 ArkTS 和资源时可以在预编译工程中重建。变更 Rust 或 C/C++ 后需在完整工程中重新生成 ZIP。

## 验证

**每个版本必须通过[数字保真发布检查](docs/fidelity.md)。** 源码 Release 构建、试装 ZIP 打包和 GitHub CI 都会运行保真检查。三项 P0（暂停恢复与跳转、CPU 负载与读取停顿、跨采样率切歌）、三项 P1（高解析长播、极限电平与真峰值、音乐低频与声道相关性）、三项 P2（OHAudio 接口、格式协商、流音效状态）和两项 P3（独立缓冲区参考模型、播放状态机模型）必须全部通过，缺少任一项即中止。测试只在主机上运行，不打入应用。主机需要 Rust、支持 GNU C11 的主机编译器 cc、Python 3.12、NumPy、支持 libmp3lame 的 FFmpeg 和 Node.js 24。首次需联网取得固定校验值的参考录音。日常 Debug 运行和预编译工程签名安装无需这套测试工具。

```sh
node --test tools/playback.test.mjs
cargo fmt --manifest-path native/Cargo.toml -- --check
cargo clippy --locked --manifest-path native/Cargo.toml --features ohos --all-targets -- -D warnings
python3 tools/fidelity.py
cargo build --locked --manifest-path native/Cargo.toml --features ohos --release --target aarch64-unknown-linux-ohos
```

| 项目 | 当前状态 |
| --- | --- |
| 16/24 位 FLAC 与 WAV，44.1、48、96、192 kHz | 48 组无损输出与参考逐样本一致，另有五种打包组合的全取值测试 |
| MP3 | 同源参考解码、电平、相对残差、低频分带和浮点写入检查 |
| 24 位 OHAudio PCM 打包 | 主机端用独立参考字节检查 S24LE、S32LE、符号和声道顺序 |
| 回调 | 主机端验证暂停、欠载、EOF 最后短包及有效帧计数 |
| 切歌事件 | 主机模拟输出，验证 WAV、FLAC、MP3 连播和重建播放流，覆盖不可读文件、时间戳缺失、随机换轮及暂停切模式 |
| 鸿蒙 Rust 交叉构建 | AArch64 静态库已构建 |
| HarmonyOS 26.0.1 仅手机调试包 | 从源码编译、Hvigor 打包及包检查通过，未签名 |
| 预编译 DevEco 工程 | 独立解压，在无 Cargo 的命令路径下重建通过，原生库、ArkTS 字节码和应用清单逐字节一致 |
| 签名、安装、设备输出 | 未接入目标手机或匹配的调试 Profile，尚未实测 |

SDK 提示并非所有设备都提供媒体元数据和音频路由查询能力。设备类型匹配失败时不显示设备名。应用对元数据读取做了能力检查和异常处理，缺少该能力时仍使用文件名，并由 Rust 解码。

真机验收应覆盖递归目录授权、长轨跳转、文件采样率切换、锁屏和控制中心、来电暂停及恢复、后台与熄屏播放，以及连续播放时的欠载和进程内存峰值。反馈问题时建议只分享“播放诊断”中的摘要。

## 许可

QyBit 采用 [PolyForm Noncommercial 1.0.0](LICENSE)，分发时请保留 [NOTICE](NOTICE)。商业许可请联系[上游项目](https://github.com/qybit-lab/qybit#许可)的版权人。MP3 解码器来自 [qybit-codecs-lite](https://github.com/qybit-lab/qybit-codecs-lite)（MIT OR Apache-2.0）。
