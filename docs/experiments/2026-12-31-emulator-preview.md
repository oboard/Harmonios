# 2026-12-31 桌面模拟器预览、捕获和挂载恢复

在 macOS arm64（Apple M1 Pro）检查 `tools/emulator`。参考了 [anshpay/simbox 的设备操作与基准测试](https://github.com/anshpay/simbox#readme) 和 [wangwanjie/SimBox 的桌面操作](https://github.com/wangwanjie/SimBox#readme)。本轮在现有 Rust / nsh 路径独立实现。没有横向性能对比，没有更改鸿蒙端或部署真机。

## 使用

在仓库根目录执行 `cargo build --manifest-path tools/emulator/Cargo.toml --release --locked`，再进入 `tools/emulator/gui` 执行 `nsh run`。使用已准备的本地固件及其对应的 cache-info.json。工具栏文件夹打开 `~/Pictures/Harmonios`。截图和视频均为当前预览尺寸，不含宿主窗口及边框。未取到真实帧时拒绝捕获。录屏需要 PATH 或 Homebrew bin 目录中可用的 FFmpeg 和 libx264。录屏没有音轨，编码目标为每秒 30 帧，静止时重复当前帧，停机或画面分辨率改变时结束当前文件。

| 快捷键 | 操作 |
| --- | --- |
| ⌘S | 保存 PNG |
| ⇧⌘R | 开始或停止录制 H.264 MP4 |
| ⌘1 | Home |
| ⌘2 | 应用切换器 |

设置中的预览上限可选 15 / 30 / 60，默认为 30。读数统计一秒内完成加载的新预览图，静止时可以为 0。它不能用作客体渲染帧率或屏幕刷新率。序号查询跳过忙锁和重复帧，前一帧完成解码前保持可见。完整会话与日志仍以 450 ms 周期查询。打开 `HM_TRACE_PRESENT=1` 可临时恢复逐帧采样日志。

## VPM 故障对照与恢复

- 使用单独的临时目录，在其下只读挂载本机已有的 OS 与 SystemOS，另建可写 overlay 和独立 IPC 目录。系统版本由挂载卷的 SystemVersion.plist 读得 iOS 27.3 / 24C69。面板来自对应的 identity，iPhone14,8，1284×2778，458 ppi。现有默认 /tmp 挂载路径已不存在。没有删除设备或重建 5.1 GiB 预处理缓存。
- 首次 CLI 未启用 GUI 已用的 `HM_PROBE_4CC664`，launchd 第 8 次 trap 在 `cache+0x4cc664` 停机，hubServices=0。对照主文件头与元数据 UUID 均为 `3530c0a00a3e381199eee499e34f2e4c` 后按 GUI 配置复测。现有探针增加真实文件长度与 UUID 匹配门控，其他缓存保持禁用，尚未根治 dyld 的 prev 为空。
- 更换挂载点后，旧 manifest 中 9 个只读源文件仍指向先前的绝对路径，三个进程都未命中预处理缓存。现按当前主文件的目录解析子文件，逐个核对名称、长度、头部 UUID，校验失败退回普通加载。保持预处理文件不变，实测命中 156 个映射条目。首次主进程映射用时 10 ms，后续一次 8 ms，两名 worker 均小于 1 ms。这是映射阶段计时，未计入后续缺页和客体启动。
- 只提供原始挂载卷时，修复缓存前后 SpringBoard 分别在 5388、5374 traps 停于 `cache+0x28dc1ac0`，没有 surface。对照试验只给独立 overlay 补充匹配的 System/Library/Caches/harmonios 目录，便见 IOMobileFramebufferShim 和两次 SwapEnd。现先用显式 rootfs 的 registry.bin，其次检查与主缓存匹配的 cache-info.json 旁的 registry.bin 和面板 identity。未将准备目录中的二进制加入客体搜索路径。
- 撤掉手工补充的元数据，使用原 overlay 复测，成功发布两帧 CpuFallback，第二帧 1284×2778，stride=5184，文件长度 18137088，实际读取 14401152 字节。GUI 原生 watcher 从 surface_latest.json 取帧并导出 642×1389 PNG，目视确认黑底白色启动标志。60 s 窗口内 mobileactivationd 有 guest-fault，随后 SpringBoard 出现未捕获的 NSException 并在 `cache+0x959fa54` 退出，40824 traps。开启 `HM_TRACE_BOOTSTRAP=1` 的 80 s 对照仍只见两次 SwapEnd。未验证主屏可交互、持续帧率或 GPU 加速，不能用 hubServices 或启动标志判定开机完成。

复测时 `OS`、`SYSOS` 指向已挂载的只读目录，`OVERLAY` 为独立可写数据目录，`IPC` 必须独占，`INFO` 为匹配的预处理目录下的 cache-info.json。不要复用运行中的 IPC 目录，启动会清理其中的临时文件。以下为本次 UUID 对应的诊断命令。

```sh
HM_IPC_DIR="$IPC" HM_HUB_SOCK="$IPC/hub.sock" HM_NATIVE_TIER1=1 \
HM_NATIVE_CONTAINERMANAGERD=0 OBJC_DISABLE_INITIALIZE_FORK_SAFETY=YES \
HM_PROBE_4CC664=1 tools/emulator/target/release/hm-emulator "$OS/sbin/launchd" \
  --mode vpm --ipc-dir "$IPC" --cache-info "$INFO" \
  --cache "$SYSOS/System/Library/Caches/com.apple.dyld/dyld_shared_cache_arm64e" \
  --rootfs "$OVERLAY" --rootfs "$OS" --rootfs "$SYSOS" \
  --max-traps 100000000 --run-ms 55000 --timeout-ms 60000
```

## 验证命令

```sh
cargo test --locked --manifest-path runtime/Cargo.toml --lib -- host::framebuffer::tests host::cache::tests
rustc --edition 2021 --test -O runtime/src/host/framebuffer.rs -o "$TMPDIR/hm-frame-test"
"$TMPDIR/hm-frame-test" --ignored --nocapture
cd tools/emulator/gui
nsh check
nsh build
HM_TEST_IPC_DIR="$IPC" cargo test --locked --manifest-path ext/harmonios-emulator-native/Cargo.toml --lib -- --include-ignored --nocapture
```

- CLI release、nsh check、nsh build 通过，保留既有编译警告。Rust 定向测试 10 项通过，性能用例单独执行。原生模块 4 项通过，涵盖 PNG 行序与 RGB 通道、缓冲复用与短读拒绝、VPM 真实帧读取、录屏结束后 FFprobe 解码。后两项默认忽略，分别需要现有 IPC surface 和 FFmpeg / FFprobe。321×481 合成输入经补边得到 322×482 H.264，约 0.6 s 内解码出 18 帧。
- nsh 0.11.1 全新 headless runner 离线解析 gtk4 时，镜像将 field-offset 0.3.6 标为 yanked。首次执行改用联网的 `nsh test App.tsx`，与用户设备数据隔离，复用本机 Cargo 与 nsh 工具缓存。
- 联网后 headless runner 构建完成。独立 HOME 的空设备库执行 `await app.keyboard.press("mod+s")`，断言出现 `Capture unavailable`，1 项通过。未操作已安装的设备，未实测 macOS 窗口里的动态帧率。临时只读挂载已卸载。

## 预览基准与回归检查

中间版只改 BMP 输出时，单独跑基准一度测到 BGRA 1.65 ms、XR10 3.41 ms，但增加测试后同一缩放路径出现 5.38 ms、11.63 ms 的回退。把半尺寸缩放改为按行选择像素格式，两个相邻的 8 字节输入块生成一个 4 字节输出，消除内层动态索引。单测覆盖带行尾填充的两种格式及四像素均值舍入。HTTP 发送和捕获通过 Arc 持有已发布 BMP，写入期间不占用镜像锁。

使用 `rustc --edition 2021 -O` 把改动前的 `2dc7c41e:runtime/src/host/framebuffer.rs` 和最终实现放在同一进程，用 `blit_iosurface_bgra` 交替先后处理相同的 1272×2860 合成帧，预热 10 对，取 101 对，计时后逐帧比较整个 BMP，全部一致。最终版本导出的实际启动帧 PNG 与优化前的截图文件也逐字节一致。

| 输入 | 原中位数 | 新中位数 | 原 P95 | 新 P95 |
| --- | ---: | ---: | ---: | ---: |
| BGRA8888 | 2.629 ms | 1.572 ms | 2.861 ms | 1.716 ms |
| BGR10_XR | 4.300 ms | 3.359 ms | 4.505 ms | 3.499 ms |

只计入缩放、格式转换和 BMP 编码。并行编译时单独进程的计时波动很大，复核时应等编译结束并交替测量。结果不包含客体绘制、文件读取、HTTP 传输或屏幕合成。

等所有构建退出后再次交替复测，BGRA 中位数 2.633 → 1.578 ms，XR10 中位数 4.469 → 3.476 ms。两轮降幅分别约为 40% 和 22%。

## 继续定位 SpringBoard 与首个合成帧

在单独的临时目录只读挂载相同 OS / SystemOS，用新建 private/var、独立 IPC 和 GUI 同一组环境变量运行 VPM。首次延长观察至 150 秒，在 SwapBegin sid=3 后，宿主向 macOS Metal 申请了 RGB10A8_2P_XR10 → BGR10_XR 视图。14:40:30 的 hm-emulator 崩溃报告中，nm_iosurface_ensure_texture 进入 _mtlValidateArgumentsForTextureViewOnDevice 后 abort。这个问题与 SpringBoard 的 NSException 是两条不同的失败路径。保留 Metal 校验，仅允许已知兼容的线性与 sRGB 格式共用视图。另一次暖启动等了 60 秒没有同时收到 backboard.watchdog 和 runningboard，随后 SpringBoard 卡在 XPC。全新目录也有一次在 40439 traps 时触发 NSException。勿把两帧启动图或 HID socket 收到数据视为主屏可操作。

新增桌面单命令入口。用 tools/converter/target/debug/harmonios shell --device "emulator:$IPC" wm size 已得到 1284x2778。继续通过该入口验证 input，不向鸿蒙宿主注入按键。
