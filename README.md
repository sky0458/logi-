# Logi+ v0.2.2 — development candidate

Windows 10/11 x64 便携式滚轮恢复工具（Rust + hidapi + Win32）。不是 Logitech 官方软件。

## 使用

下载本分支 Actions 构建产物，解压到有权读写的目录。退出 v0.1.1 后，将已验证的 logi-plus.toml 复制到新 EXE 同目录。启动会读取旧配置并备份为 logi-plus.toml.v01.bak，保留设备绑定、滚轮基准及调优参数。不要用 example.toml 覆盖实际配置。双击 EXE 驻留托盘；双击托盘图标打开控制面板；首次无配置会扫描并展示可选设备，确认 Windows 滚轮正常后才能捕获。多设备需明确选择。同 PID 多个接收器的歧义仍拒绝自动选取。

界面支持扫描、捕获、重新捕获、立即修复、暂停/恢复、参数编辑及保存、默认参数、日志目录、关于和退出。关闭控制面板隐藏，退出才停止任务。若托盘不可用则显示窗口。参数修改需 Save settings；重置仅暂存默认调优值，保留绑定，仍需保存。启动项默认关闭，使用 HKCU Run，保存后生效。启动项失效时提示重新保存。

## CLI (CMD / PowerShell)

GUI 子系统 EXE，显式 CLI 自动连接父控制台，保留重定向句柄。在 PowerShell 中如需要等待 GUI 子系统进程，可使用 Start-Process -Wait -PassThru -RedirectStandardOutput。

- logi-plus.exe list：只读诊断并输出支持设备。
- logi-plus.exe capture C52B 1：示例，请替换实际 PID 和 slot。仅在滚轮正常时执行；不覆盖已有配置。
- logi-plus.exe watch：命令行后台监控。
- logi-plus.exe fix：单次修复及读回。
- logi-plus.exe dry-run：只读监控。
- logi-plus.exe status：当前会话是否已有实例，以及默认配置路径。
- logi-plus.exe --version / help / gui。

同时只能运行一个 v0.2.0 实例；与旧版或第三方 HID 工具不互斥，请先退出它们。已有后台进程时，CLI 设备操作明确拒绝，可使用 GUI。

## 配置与原理

详细字段见示例配置。resolution=captured/low/high；默认轮询 1000ms，HID 超时 350ms，回连等待 250ms，失败退避；dry_run 禁止所有写入。自动修复暂停时可以手动修复（dry_run 仍有效）。重新捕获会更新正常基准，保留其他调优参数，但恢复 captured 策略。配置原子替换，异常保留旧文件。日志默认 INFO，5MB × 3 个文件，支持 ERROR/WARN/INFO/DEBUG/TRACE/OFF。日志在配置文件旁的 logs 目录；写入失败不终止修复。计数仅为本次进程会话内统计。

支持 Logitech HID++ 0x2121；优联和 Bolt 的 FF00:0001/0002 collection；v0.1.1 已在 USB Hub + Unifying C52B、HID++ 4.5、slot 1 实机验证。核心协议不修改 Windows 全局滚动配置、不模拟输入、不联网。单工作线程串行化所有设备访问并复用有效 HID 句柄，失败时释放句柄后重探测；每次探测重新查 Feature Index，以避免复用失效索引。保留长短报文回退。用户权限可能受企业安全策略限制，不绕过策略。

## 验收与限制

Windows CI 执行单元测试、lint、fmt、release 编译及 CLI/GUI 启停 smoke。GUI smoke 不操作真实 HID。正式发布前必须完成 Android/Windows 连续切换、Hub 拔插、休眠唤醒、旧配置迁移、单实例、开机启动、24 小时资源占用实机验证。当前不保证 20MB 内存或 2 秒回连目标；未提供多鼠标同时修复。功能性 CI 不等同于硬件验收。

协议依据：https://lekensteyn.nl/files/logitech/x2121_hires_wheel.pdf

## 0.2.1 event-driven USB and tray

USB HID arrival/removal via CM_Register_Notification wakes the worker immediately, without waiting for the configured poll interval. Event path skips fixed settle delay and retries within the fast retry budget. Polling remains active for fallback. Set detection_mode="polling" to opt out. Windows 11 tray uses notification version 4, an opaque high-contrast icon, re-registers after TaskbarCreated and retries failed registration. The shell may still place the icon in its overflow area; user visibility preference is respected.

Unifying wireless events: the receiver notification register is read and only its wireless bit is set if necessary (never in dry-run/paused mode). Dedicated blocking reader threads own separate read handles and forward exact responses to the single serialized writer. Notification and command replies are demultiplexed; on reader failure the session reopens using the previous synchronous transport. Bolt stays USB-event + polling until its notification protocol is independently validated. The 5 s steady-state check is used only after an actual wireless notification is observed and both USB registration and wireless reader remain available. Otherwise the configured legacy poll intervals are retained. No event-only mode (missed notifications must not prevent recovery). Hybrid mode, USB/HID++ toggles, fast probe timeout and retry budget are editable in the control panel. Retry delays and hybrid online poll interval are TOML-only. The runtime status shows last source and aggregate metrics; DEBUG logs add probe duration. The tray status reports Shell registration; Win11 may put a registered icon in the system overflow area. Open taskbar settings → Other system tray icons to pin it if desired.

## 0.2.2 — Windows desktop accessibility hotfix

Double-click or `gui` always opens the control panel, even if start_minimized=true. Only the explicit `--background` login mode may hide on startup. Save startup settings again to refresh old HKCU Run entries. If tray registration fails, closing the panel minimizes to the taskbar instead of losing the entry point. The tray uses a Windows stock icon for this hotfix; the original mouse icon is retained for the window. Windows may place the icon in overflow. If another instance has no responsive GUI, a visible error is shown instead of a silent exit. The singleton name is unchanged to prevent two versions from accessing HID concurrently. GUI smoke checks real show/hide/reopen state without accessing physical devices; actual Win11 LTSC taskbar visibility remains a hardware acceptance item.
