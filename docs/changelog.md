# changelog

## v0.1.1 (2027-01-01)
- 修 GUI 中文豆腐块：egui 默认字体无中文，启动时加载 Windows 系统中文字体
  （微软雅黑 msyh.ttc，回退 simhei/simsun/Deng），注册为 Proportional/Monospace
  首选字体；找不到时保持默认字体不影响启动。
- 验证：Windows 交叉编译 PE32+ GUI 成功、Linux cargo check 通过。
  未真机验证中文显示（等用户覆盖新版看截图）。

## v0.1.0 (2027-01-01)
- 首版：Rust + egui 小窗、任务栏托盘（关窗最小化到托盘）、无控制台黑框。
- Token 授权添加/删除；工作目录默认程序所在目录，目录内直接操作，
  目录外弹窗授权（一次/记住/拒绝），记住规则可删。
- HTTP API：health/list/read/write/exec，只绑 Tailscale 100.64/10 +
  EasyTier 10.144.144/24 + 127.0.0.1。
- TCP 本地代理配置（默认 Fusion MCP 27183->127.0.0.1:27182），增删热生效。
- EasyTier sidecar：GUI 填网络名/密钥/节点启停 easytier-core.exe；
  评估嵌入 crate 太重，改 sidecar 可选包，用户少装东西。
- 蕊蕊侧 tools/client.py。
- 验证：Linux 回环 health/write/read/list/exec/目录外403/错token401/代理转发全过；
  Windows 交叉编译 PE32+ GUI 3.3MB 单文件（libunwind 静态链接，仅系统 DLL）。
  未真机验证：托盘/GUI 观感、EasyTier 组网、管理员权限弹窗。
