# Logi+

Rust + hidapi Windows 便携工具：针对 Logitech 鼠标从 Android Easy-Switch 回到 USB 接收器后滚动速度异常的问题，恢复事先记录的原生 HID 滚轮模式。

**状态：v0.1.1 实验版。** 仅支持暴露 HID++ 2.0 HiRes Wheel (0x2121) 的设备与 FF00/0001 短报文和 FF00/0002 长报文端点；Bolt / Unifying 实际兼容性需实机确认。不是官方 Logitech 软件。

## 使用

从 Actions 的 Windows build and tests 成功记录下载 logi-plus-windows-x64 artifact，解压到本人有权使用的目录。无需安装 Options+、额外驱动或管理员权限（企业策略可能限制 HID 访问及程序执行，须遵循公司规定）。

在 PowerShell 进入解压目录：

1. 在 Windows 滚轮正常时执行 ` .\logi-plus.exe list `，找出接收器的十六进制 PID 和有 HiRes Wheel 的 slot。list 只读探测 1..6，等待离线槽位超时属于正常。
2. 例如 ` .\logi-plus.exe capture C548 1 `。用实际 PID 和 slot 替换示例；捕获当前正常模式，生成 EXE 同目录 logi-plus.toml，不覆盖已有文件。
3. ` .\logi-plus.exe watch ` 持续监测。Ctrl+C 停止。也可运行不带参数的 EXE。先退出其他实例以免争抢设备。
4. ` .\logi-plus.exe fix ` 单次恢复并读回验证；` .\logi-plus.exe dry-run ` 只读监控。
5. 如需持久日志：` .\logi-plus.exe watch 2>&1 | Tee-Object -FilePath logi-plus.log `。定期清理日志。
6. 如允许用户级启动，可自行将 EXE 快捷方式加入 shell:startup；程序不自动修改系统配置。

## 参数

| 字段 | 含义 |
|---|---|
| receiver_pid / slot | 明确指定唯一接收器及目标鼠标槽位 |
| receiver_serial | capture 自动记录（若系统提供），不建议手改 |
| baseline_mode | 正常状态 0、2、4、6；capture 自动生成 |
| resolution | captured（推荐）、low、high；仅覆盖分辨率位 |
| poll_ms | 轮询间隔，默认 1000，范围 250..60000 |
| timeout_ms | 单次 HID++ 响应超时，默认 350，范围 50..5000 |
| settle_ms | 恢复连接后延迟，默认 250，最大 5000 |
| force_on_reconnect | 回连时即使模式相同也重写并验证 |
| dry_run | true 时禁止写入设备 |

修改配置后重启程序生效。若捕获了异常状态，先手动恢复正常，再删除或重命名配置并重新 capture。若更换鼠标或重新配对，请重新 capture。

## 实现

- Windows 自带 HID 驱动 + hidapi windows-native 后端。
- 仅 Logitech 046d / FF00:0001、FF00:0002 HID++ 端点；显式 PID、槽位和可用的接收器序列号限定写入范围，同一类型多个匹配端点时拒绝。
- root GetFeature 动态获取 0x2121 索引，GetWheelMode 读取，SetWheelMode 恢复，并再次读回校验。
- 轮询同时检查状态漂移，即使错过短暂断线也可能修复；目标一致时不重复写（首次/回连可强制刷新）。
- 保留捕获时的反向滚动位，不允许 HID++ diversion，避免把原生滚动事件改送给软件。不调整 Windows 系统滚轮行数、不模拟输入、不联网。
- 无法确认鼠标是否因固件/Windows 缓存而出现异常；如果同一滚轮模式重写仍无效，则需要进一步实机定位。不支持 0x2121 的设备直接报错。不保证轮询能捕捉极短暂的切换，也可能增加电量消耗。
- 本版本不识别槽位重新配对后的新设备身份；重新配对后必须重做 capture。普通用户 HID 访问仍取决于终端策略。

## 构建与验收

GitHub Actions 在 windows-latest 执行 cargo test、release 构建、CLI smoke test，并上传 EXE、文档、示例配置、Cargo.lock 和 SHA256。初版尚无提交的 Cargo.lock，CI 首次生成，后续应纳入版本控制。CI 测试为模拟 HID 报文和配置验证，不等同于硬件测试。

实机验收：正常 Windows capture；切到 Android 使用滚轮；切回 Windows 确认自动恢复；连续切换至少 20 次；快速切换、休眠唤醒、拔插接收器、其他应用共存。保留日志用于排障。

协议依据：Logitech HID++ HiRes Wheel 0x2121 公开规范 https://lekensteyn.nl/files/logitech/x2121_hires_wheel.pdf ；hidapi Rust https://docs.rs/hidapi/ 。

## v0.1.1：Unifying 实机诊断修复

- 优联 C52B/C532：分别打开短、长 HID++ collection，优先短报文请求，同时读取两类响应；只读 feature 探测失败时允许切换长报文。禁止因失败直接盲写。
- list 打印全部 Logitech HID collection、每个 slot 的 ping、feature 查询结果及错误。只读探测旧版 0x2120、0x2130、0x2100，不把它们当作 0x2121 写入。
- 修复 Windows 可能返回补齐后的 HID 写入长度的问题；设置 0x2121 时保留现有模式的扩展位及后续两字节。
- 将空字符串接收器序列号视为缺失。多个同类型端点仍拒绝自动选择；如果存在多个相同 PID 的接收器，请只保留目标设备后重新捕获。
- 使用鼠标正常连接 Windows 时运行 logi-plus.exe list；仅根据 SUPPORTED 行执行 capture。若没有 SUPPORTED，请保存 list 完整输出（CMD: logi-plus.exe list > diagnosis.txt 2>&1）。仍需实机验证，不能保证所有 Unifying 鼠标支持 0x2121。
