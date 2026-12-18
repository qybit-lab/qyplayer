# 数字保真发布检查

每个版本发布前，对待发布的提交执行以下命令。两条命令都应退出 0。发布负责人应核对测试记录与版本对应的提交一致。

```sh
node --test tools/playback.test.mjs
python3 tools/fidelity.py
```

完整源码工程的 DevEco Release 原生构建会调用第二条命令。生成带预编译库的试装包时，`tools/phone_project.py` 也会重新跑保真测试，在通过前不会打开目标 ZIP 写入。切换分支或复用构建目录时，先从当前源码清理重建 HAP，避免旧的二进制残留。日常 Debug 运行和用户下载预编译工程后的签名安装保持原流程。

## 与应用隔离

保真检查只在开发电脑或 CI 上运行。Cargo 为主机单独编译测试程序，Rust 测试模块由 `#[cfg(test)]` 隔离，模拟输出驱动另排除 OHOS 目标。CMake 只检查主机命令的退出状态，手机库由独立的 OHOS 构建生成。测试脚本、主机程序、参考音频和 CSV 均不进入 HAP 或预编译工程 ZIP。应用启动、播放和后台运行时不执行这套检查，也不需要联网下载素材。

## 环境与素材

- 建议 Linux 主机、稳定版 Rust（最低 1.88）、Python 3.12、NumPy、支持 libmp3lame 的 FFmpeg 和 Node.js 24。Python 依赖可用 `python3 -m pip install numpy==2.3.5` 安装。DevEco 构建进程也需能查到这些主机工具。
- Rust 测试使用 Unix 文件描述符。在 Windows 上，入口会通过 WSL 运行保真检查，需在 WSL 中另备 Rust、Python、NumPy 和 FFmpeg。Windows 和 macOS 尚未验证。
- 首次检查会按 Cargo.lock 拉取依赖并下载两份测试素材，保存在 `build/fidelity-inputs/`。每次都核对 SHA-256。离线环境可以预置相同内容的 `piano.ogg` 和 `bass.ogg`。缺失、损坏或无法下载会导致检查失败。构建清理可能移除缓存。
- 测试素材取自 librosa 的音频库，使用其[公开校验值](https://github.com/librosa/librosa/blob/main/librosa/util/example_data/registry.txt)。钢琴为 Lena Orsa 的 [Pistachio Ice Cream Ragtime](https://librosa.org/data/audio/442789__lena-orsa__happy-music-pistachio-ice-cream-ragtime.txt)。鼓贝斯为 Admiral Bob feat. Snowflake 的 [Choice](https://librosa.org/data/audio/admiralbob77_-_Choice_-_Drum-bass.txt)，由 Brian McFee 截取并处理。两段素材均有非商业许可限制，详见各自署名链接。录音及测试工具均不打入应用。
- 仅在制备测试输入时，将钢琴片段转为 48 kHz、16 位、302712 帧的立体声 WAV 并生成对应 FLAC，将鼓贝斯转为 44.1 kHz、24 位 FLAC。音乐样本的无损比较从制备好的 WAV 或 FLAC 开始。合成信号另有直接生成的原始 PCM 作为基准。

## 通过条件

1. 在当前工作目录的源码上构建 Release 版 Rust 主机测试，启用 ohos 特性和锁定依赖。常规测试包括五种整数容器组合，共穷举 33,751,040 个样本值。16 位分别装入 16、24、32 位容器，24 位分别装入 24、32 位容器。按有符号小端读回，宽容器只允许低位补零。
2. `capture_fidelity_pcm` 是外部驱动的测试入口，普通 Cargo 测试将其标为 ignored。保真脚本按精确名称显式执行 52 次，每次使用独立进程。捕获缺失会导致失败。先保留解码器输出，再用同一个输入走真实 Rust 播放调度、可视化旁路、PCM 队列和写入回调。主机模拟 OHAudio 拉取与设备协商。
3. 48 组无损输出包括 40 组合成信号与 8 组音乐。FLAC 和整数 WAV 覆盖双声道、16/24 位、44.1/48/96/192 kHz。按小端高位对齐至 S32，长度、顺序、每个样本必须与 FFmpeg 参考一致。禁止裁剪、时间对齐或补偿增益。四种采样率下检测 20 至 250 Hz 的 11 个低频点和 1、12 kHz 两个对照点，检查同相与反相。故意注入最低位变化、半幅衰减、交换声道和丢帧，比较器必须全部识别。
4. 对两段音乐分别编码 128 和 320 kbps MP3。解码器至回调的 F32 位模式必须相同。比较同一 MP3 的 QyPlayer 和 FFmpeg 解码结果，帧数必须一致、样本有限、整体电平绝对偏差小于 0.01 dB、相对残差低于 −75 dB。分左右声道统计 20–80、80–160、160–250 Hz 三段能量，每段绝对偏差小于 0.01 dB。使用一秒 Hann 窗，频段含下限、不含上限，忽略不足一秒的末窗。全曲逐样本比较保留完整末尾。
5. 完整矩阵通过后，`build/fidelity/` 内生成 `results.csv`、`frequencies.csv`、`mp3-bass.csv`。分别核对 52、52、24 行数据。不同 FFmpeg 版本可能产生不同编码文件哈希，同一次测试使用同一份输入作为参考。

## 缓冲余量

文件已全部解码时，队列随播放自然耗尽。最低余量只记录 EOF 之前完整满足回调请求后的剩余帧数。3 秒的测试文件可能在首次回调前全部入队，导致统计值为未测得。延迟集成用例改用 30 秒素材以超过队列容量，并保留原有时间和余量断言。独立回调测试覆盖部分读取、完整读取及 EOF 排空。

这些检查覆盖提交给 OHAudio 前的应用侧数字数据。实际设备混音、系统增益、欠载造成的时间间隙和硬件端 Bit-perfect 仍需单独验证。
