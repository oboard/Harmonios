# Apple TV 4K 与桌面款 HomeView

2026-12-27 在独立 worktree 的 `codex/tvos-homeview` 分支开发，基线为 `dcd32e34`。按要求只做单元测试。本文记录代码路径和预期操作，未验证实际启动、视频输出或性能。

## 参考与实现

对照本地 `external_refs/iDroid/docs/tvos.md`、`docs/homeview.md`、`tools/fwprep/ota.go` 和输入、显示、用户卷实现。两种固件都报告 Apple TVOS。转换器接受 tvOS 设备平台，通过设备树区分机型，并在安装器写入实例前校验。版本与构建号来自固件。

| 实例 | 设备树 | 启动器 | 逻辑面板 | 输入 |
| --- | --- | --- | --- | --- |
| Apple TV 4K | AppleTV14,1 / J255AP | PineBoard | 3840 × 2160 | HID 键盘与媒体键 |
| 桌面款 HomeView | HomeAccessory17,1 / J490AP | BreadBoard | 1088 × 1088 | 触屏 |

两种实例沿用项目的图形后端和独立 VM 根目录。转换器和运行时的 launchd 裁剪均保留对应启动器，启动完成要求启动器存活并已有画面。HomeView 用户卷仅在实例内记录一个持久化 UUID，使用目录承载数据，不提供独立分区或新的安全边界。壁挂款和 HomePod 未纳入。

## 准备与操作

- 在安装器新建对应实例，再导入本地固件。HomeView 可选择包含桌面款的组合 IPSW，转换器优先匹配 J490AP 的设备树与系统镜像。
- Apple TV 可导入匹配机型的本地镜像。只有完整 OTA 时，在 macOS 上使用单独构建的 host 版 fwprep，输出卷须预留至少 48 GiB 并支持硬链接。仅使用有权使用的完整固件。示例中的路径需按实际文件位置替换。

```sh
(cd external_refs/iDroid && scripts/build-fwprep.sh host)
python3 scripts/prepare_tvos.py --fwprep external_refs/iDroid/build/host/fwprep \
  /path/to/full.aea /path/to/AppleTV.ipsw
```

脚本在区分大小写的临时 APFS 映像中解包，检查系统版本、启动文件与缓存，生成供本项目本地导入的 ZIP，不能用于设备恢复。脚本拒绝覆盖现有文件。卸载失败时会保留目录并打印挂载点，先用 `hdiutil detach` 卸载该挂载点，再清理该次临时目录。没有内置在线下载或端侧 OTA 转换。

- Apple TV 本机画面支持单指滑动一步、轻点确认、按住至少 500 ms 后松开回主屏幕。底部可返回、回主屏幕、播放或暂停。外接键盘可用方向键、回车、Esc、Home、空格或媒体键。
- 两种本机画面均可双指缩放至 4 倍、平移和缩回居中。HomeView 从方形画面底边上滑，锁定缩放后将多指触摸交给系统。
- 有线视频连接或无线投屏由宿主系统建立。系统提供扩展屏或独立屏时，尝试在该屏打开独立窗口并切换渲染表面。手机保留遥控，空闲 15 秒变黑，触摸唤醒。可手动切回本机或再次送出。拔线、切后台、显示器 ID 错误或超时会释放外屏并回退。仅提供镜像时沿用系统镜像，画面会带本地控件。没有自建无线传输协议，也未新增音频、受保护视频或 HDMI 模式控制。

## 单元验证

本次共 66 项通过、2 项基线失败。Rust 测试共享本 worktree 的 target，降低磁盘开销。Node 使用支持 TypeScript 类型剥离的版本。

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_TEST_OPT_LEVEL=0 CARGO_INCREMENTAL=0
cargo test --manifest-path crates/harmonios-format/Cargo.toml --locked --lib
cargo test --manifest-path tools/converter/Cargo.toml --locked --lib -- tv_launchd tv_firmware combined_homeview prepares_data_volume cache_soname full_mode_scans literal_target branch_targets selection_cannot fast_svc_stub elf_verify
cargo test --manifest-path ohos-installer/rust/Cargo.toml --locked --lib
cargo test --manifest-path runtime/Cargo.toml --locked --lib -- proc_info::tests tv_guest load_identity_from_ios_root homeview_volume process_profile shared_event_registry_and_swap_end render_scale_computes post_process_registry_injects_hid watchos_boot_prep --test-threads=1
node --test tests/tv_*.mjs
python3 -B tests/test_prepare_tvos.py
```

- 格式库 22、转换器 11、安装器 7、运行时 14、Node 9、Python 3 项通过。模拟显示设备覆盖预连接、拒绝错误屏幕、断连、迟到回调和手动切换。Python 使用合成文件，没有执行真实 OTA 解包。9 个修改过的 ETS 文件通过本地 SDK 语法解析，未做完整类型检查、打包、部署或集成测试。
- 运行时另外两项在未改动的基线分别复现。`setcontrol_threadname_succeeds_for_current_process` 的未知 flavor 返回成功，断言预期 EINVAL。`load_identity_from_ios_root_parses_identity_file` 的旧手机标识会自动提升为 iPhone15,3，测试仍期望 iPhone14,8。保留两项失败，未改动相关手机逻辑。
- 进程分类测试中原有普通前台应用线程数断言仍为 12，基线已调至 32。同步该断言，未修改线程数策略。
- 新 worktree 编译前须初始化锁定的 `external_refs/metal2vulkan` 子模块。空间不足时仅检出所需 crate，共用测试目标目录。单独归档基线做复现时须包括 `tests/fixtures`，否则编译找不到 return42.macho。macOS 临时目录存在路径别名，校验解包目录前先解析真实路径，避免误拒绝合法文件。

## PR #35 合入 main 复核

- 在独立目录将 bafa50d1 合并到 964921cc。保留两份开发记录和普通实例 v80 启动缓存，TV 单独使用 tv1。修复 TvOutputAbility 启动画面资源和 TvPanel 的 ArkUI 方法名冲突，CLI 测试按实际帮助文本检查位置参数。
- 重新运行格式库 22 项、转换器 11 项、CLI 4 项、安装器 7 项、Node TV 与 Duo 17 项、Python 3 项。运行时 13 项定向测试通过。并发交叉编译导致本机内存压力，停止了重复的主机 Metal 编译，运行时测试使用 --no-default-features 和 --test-threads=1。模拟器和安装器 default@CompileArkTS 均成功。未在设备启动 TV 或 HomeView。
