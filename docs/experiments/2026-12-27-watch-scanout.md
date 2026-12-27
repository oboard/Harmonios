# 2026-12-27 多实例合成与 Watch 交互

## v1001546 基线

- MRT-AL10，无线 HDC。开始时实际运行 Watch7,1 / 24S118，宿主 33373，屏幕 352×430 @2x。接手记录中的 iPhone19,4 是前一次运行，以下 Duo 数据来自既有日志。按用户要求，本轮只启动 Watch。
- 用 `bm dump -n fun.oboard.harmonios` 复核 harmonios=e4d362985d832231、hmruntime=2cde868762e4756b。设备侧统一盖章为 1001285，不能用它判别构建。保留既有 8 ms 背压、方向试验、SwapEnd 和 swapchain 诊断。
- 普通 iPhone 宿主 23438 出现 `Skipping legacy backboardd sw_renderer`、QuartzCore.default.metallib 和 GPU zero-copy，Duo 26691 和 Watch 33373 缺少这些行，SwapEnd 前 8 次为 CpuFallback。注册 MTLDevice 只证明设备可用。采样间隔包含静止时间时，不能把 300 帧除以墙钟时间当成动画帧率。
- 只读遍历各 VM 的 rootfs.erofs 目录和 inode。Watch、Duo 的 QuartzCore.framework/default.metallib 分别为 15629280、11038816 字节。调试 shell 的 ls/stat 只看可写目录会误报缺失。Watch 临时将本机镜像内同一文件复制到可写目录，宿主 37824 仍为 CpuFallback。已移除试验文件和空目录。不能跨固件复制 metallib，也不应据此重装或重置数据。
- 定位到 cache_image.cpp 仅匹配 libhm_sys_backboardd.so，但多实例 HSP 使用 libhm_<slot>_sys_backboardd.so。旧目标补丁使 QuartzCore 选择 sw_renderer 并返回空 Metal 上下文。改为和 OpenBundleDescriptor 共享库名生成器，保留共享 overlay 前提和 HM_BACKBOARDD_SW_RENDERER=1 显式回退。独立 C++17 测试覆盖空槽、Watch、Duo、其他槽和同名后缀。

## Watch 现场

- `harmonios shell --device 10.0.0.140:37269 'ps'` 确认真实 mobiletimerd PID 62。profile 中 disabled 的是替代路由。错误标识 com.apple.NanoTimer 未启动，`open com.apple.private.NanoTimer` 在 14:30:55 排队，14:31:15 执行，14:31:16 出现 PID 77，随后被回收。不能把排队成功当成启动或计时成功。
- 首次侧键 14:31:04.512，14:31:04.585 拉起 nanopassd，14:31:06.401 PID 75 SIGTRAP，后续另有 PID 80。Carousel 早在 14:30:56 就处于同步等待，时间上与 open 请求重叠。14:31:12 采样 sys=-38，14:31:20 恢复出帧。缺少单独触发侧键的对照，尚不能将停顿归因于 nanopassd。
- 原生 SimHidButton 已见多组 0x0c/0x40 按下释放，最短仅 8 ms。表冠事件补齐末指离开、Cancel、组件销毁时的释放。原表壳和 42 vp 按钮列一起居中，表壳相对表带左移 21 vp。改为表壳单独居中，按钮贴在右边。
- 14:33:36 诊断 Carousel 期间观察到宿主主线程 33953 ProbeSignal SIGSEGV，之后宿主已退出。避免再次枚举完整类表，优先使用已有日志、截图和限量方法查询。恢复时通过 HarmoniosAbility 指定 Watch 的 vmOsType、vmRootDir、vmCacheModule 和 vmSystmModule，保留数据。交互只用 harmonios shell。

## 修复、安装与证据

- 旧 Watch 的 65 个 FaceBundles 目录均可见。对照安装器 work/vm_sysroot 下相同 UUID 的 cache-info.json 和 demand.json，3,059 条路径集合相等，含 2,373 个 .framework/ 路径和 65 个 /FaceBundles/ 路径。独立二进制另走系统 AOT 打包。原 launchd.plist.orig 有 NTKFaceSnapshotService，原 ios-system-targets.json 却没有 NanoTimeKit.framework/XPCServices 下 4 个服务。基线日志 nanotimekitd 查找 NTKFaceSnapshotService 触发 15 次 SimAbsentStorm，ClockFace 也找不到 BundleComplicationMigrationService。
- 早期只给收集器补了一个框架，已撤掉，未用该规则重建手机系统包。改为从根目录遍历全部框架，扫描嵌套、版本目录、应用私有框架和 XPC 服务，不跟随目录链接。按 Mach-O 头识别特殊命名的二进制，普通资源继续随镜像流式写入。系统修复同时处理分离的 SystemOS 和 RootFS，跳过用户卷初始化。复测 5 项转换器测试和 6 项运行时定向测试（主机无 Metal）成功。
- 主分支已合入 PR #35（f7960432），单独合并，未带入本地设备调试改动。合并复核见同日 TV 记录。
- 15:04 v1001547，bm dump 验证 harmonios=addadd9dfe3dbfdc，hmruntime=667b3d72cfadf340，hmc_e663=d6bc8300d2d7fbd1+f2129dfc17b11c0a，hms_e663=9aae2a92e15c585e。只升级运行环境，未换系统包。Watch 进程 57234，backboardd 39，Carousel 25。15:05:00 跳过软件补丁，15:05:01 加载 QuartzCore/default.metallib，首两帧 Direct(1/2) 与 GPU zero-copy direct=1。冷启动 BOOT_READY 47.303s 时仅 3 帧，之后才显示表盘。表盘闲置出帧 15 FPS。15:10:05–07 三个活动窗口为 58.3/58.5/56.9 FPS，presentUs p50 为 728/655/713。其后有 47.9、46.6 FPS 和长间隔；presentUs 不测完整 GPU 执行时间。
- 1272×2860 真机截图缩放至宽 369，表带中心 x=184.5、表壳中心 x≈185。通过 crown → input tap 280 276 进入设置，input swipe 176 340 176 130 420 后顶部有真实背景模糊。两张原图 (225,815)-(1055,1045) 区域 R>210、G<110、B>210 计数均为 0，用户也确认洋红消失。侧键之后进程存活，未见 nanopassd 循环崩溃，但控制中心未验证。crown2 未在设置页调出切换器。
- Duo 只做离线分析。v1001546 的 CPU 路径没有更新 LAST_SRC_LANDSCAPE，ArkTS 轮询会收窄至右页。增加 CPU 方向同步，展开时面朝上/下保留横向，切换后向现有方向队列发送 HID 事件。未验证真机 UIKit 布局和双显示。禁止恢复杀进程的旧切屏实现。
- 着色器复用原有 metal2vulkan 目录。用每个 VM 的管线描述记录做下次启动的 Device::warm，按本次首次使用排序，后台分批写入，上限 512 条/2 MiB，预热驱动缓存新增预算 16 MiB。HM_PIPELINE_WARMUP=0 可停用；只清理对应 pipelines-<slot>.bin 可回到无记录状态。独立记录编解码测试 2 项通过，待上机确认。

## 完整安装、管线预热与 Duo 真机复测

- v1001548 的系统准备改成递归扫描 SystemOS 和 RootFS 全树，识别嵌套、版本化和非标准文件名的框架 Mach-O，跳过符号链接环。资源仍由 EROFS 提供，不用逐框架补白名单。只更新系统模块，不重置用户数据。由设备上原始 Watch IPSW 的临时副本运行 updateIossystm，job watchscan1798355733 成功，事后清掉临时副本。staging 有 2358 个 framework 目录。缓存清单与需求集合 3059 项相等，其中 2373 个 framework 路径，65 个表盘 bundle。系统 targets 1187 → 1514，旧项全保留，framework 可执行文件 258 → 585，含原先缺的四个 NTKFace 相关项，XPC 路径 10 → 214。
- bm dump 核对 v1001548 的 harmonios=12805c569316e48a、hmruntime=d41bbbec222fa7cf、hms_e663=a2368da3eeac89e2，hmc_e663 未变。BundleComplicationMigrationService 66、NTKFaceSnapshotService 68 实际启动。后者 15:23:03.372 SIGTRAP，cache UUID 5d2c3c24243038ad87c8de1e45cab89c 的 cache+0x91e77258 映射到 NTKWarlockFaceBundle+0x1f258，重启为 71。不能据安装完整断言新增表盘已修复。mobiletimerd 曾以 61 运行，NanoTimer 被回收，未验证到期提醒。Watch 暂停会循环崩溃的 nanopassd，钱包配对功能不可用。侧键、表冠双击仍须单独验证。
- v1001548 Watch host 4062 首次前三条管线 createUs=86731 maxUs=67400，后续 36 条累计 12.256 秒、单条最高 918389 微秒。v1001549 harmonios=fafbee285193b68e、hmruntime=c77ddc1ff0aa8c4c，host 6950 加载 96 KiB 历史，warmed=42 translated=9 unread=0 failed=0 skipped=0，前三条 createUs=32278 maxUs=19203。属于启动预热，首次遇到的动态管线仍需现场编译。不能据此断定 CPU 或 GPU 饱和。完成预热取证后按用户要求切回 Duo。
- Duo 用 HarmoniosAbility 参数 vmOsType ios、vmRootDir vms/ios-my5bjd92/ios-root、vmCacheModule hmc_0cbc、vmSystmModule hms_0cbc。核对 active_vm.json。不要用未指定实例的 aa start，安装器 activeId 可能与运行中实例不同。缓存 aef0c427956785ba+59e6f22f619b6a4e、系统 ecb6794d59256383。v1001549 展开冷启 22.028 秒，首帧 Direct(1/2)，画面居中偏窄，UIScreen 仍为 669×951。合上时出现 THREAD_BLOCK_3S/6S。去掉持有 IOKit 写锁时的方向发布，将重配置放到独立线程，锁外发布 HID。
- v1001550 hmruntime=feb388dfdc5cbdbc、harmonios=fafbee285193b68e。关闭态 19.646 秒。展开仍读到 UIScreen 466×678。15:32:08 对 backboardd 查询 availableModes 时 probe drain faulted，宿主 w40:backboardd SIGSEGV。不要把这次退出归因于折叠，避免向 backboardd 发嵌套 ObjC 探针。用相同实例参数恢复，host 19901，冷启动 18.913 秒，预热 46 条另转换 14 条。harmonios shell --device 10.0.0.140:37269 'input hinge 180' 和 'input hinge 0' 两轮，posture 2→0→2→0，SpringBoard 25 / backboardd 40 保持，合上可滑动。长滑 SimFps1s 47.2 和 38.5 FPS。wm size 随展开变为 2853×2007，并不能证明 UIKit 也切换。
- 从该实例 System/Library/Caches/harmonios/registry.bin 核实 product/display0 rotation=0，display1 rotation=270，dispsec canvas-width=2007 canvas-height=2853，真实 product island-notch-location=144。原合成器只给 disp0 增加服务，不能简单删除 prune，否则客体等不到第二个服务。
