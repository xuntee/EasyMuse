# changelog

## v0.2.0 (2027-01-01)
- EasyTier 一键开局：easytier-core.exe + wintun.dll 用 include_bytes 嵌入
  muse-sync.exe 单文件（约 27MB），启动组网时释放到同目录 .muse-sync-bin/，
  不再需要可选包/同目录放文件。嵌入二进制来自官方 v2.7.2，
  sha256: easytier-core.exe e0b4c1fdb1041e179235451ad6433d691e4b2978e87e8c762db48cb7baa747a9，
  wintun.dll e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce。
  assets/ 二进制不入 git（.gitignore），重编前从官方 release 放回 assets/。
- GUI「EasyTier」页改一键开局：用户填网络名（空则自动 muse-xxxxxx），
  点按钮自动生成 ET 密钥、预置节点 tcp://38.147.105.194:11010、启动组网，
  并生成一行配对码 muse-sync://pair/<base64url(JSON)>（含网络名+ET密钥+
  节点+Token+端口）可复制，发给蕊蕊粘贴即可加入。高级字段保留可改。
- 非管理员运行时 GUI 黄字提示右键以管理员身份运行（建虚拟网卡需要）。
- 服务/代理改为虚拟 IP 监听器：每 3 秒重扫，组网后新虚拟 IP 自动绑上，
  不用重启 muse-sync。绑定范围增加 EasyTier 10.126.126/24（实测 DHCP 段）。
- 蕊蕊侧 client.py 新增 pair/join：粘贴配对码解码存 .pair.json(0600)，
  join 另启动云端 easytier-core（no-tun + socks5 11080）加入同一网络。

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

## v0.2.1 (2027-01-01)
- 修托盘菜单无效：原来在 eframe update() 里 try_recv 轮询托盘/菜单事件，
  窗口隐藏到托盘后 update() 不再被调用、事件循环睡着，打开/退出点了没反应。
  改用 tray-icon 官方推荐的 set_event_handler，handler 里用 egui Context
  唤醒并显示窗口，退出先停 EasyTier 再 exit。托盘在 eframe 创建回调里建
  （事件循环已运行），左键单击/双击打开、右键菜单，失败写日志页不再静默。
- 图标：新增蓝色同步箭头图标（assets/muse-sync.ico 多尺寸 16-256 +
  icon32.rgba），exe 资源、托盘、窗口标题栏共用同一图标。
- 软件信息：build.rs 用 llvm-rc 编译 assets/app.rc 嵌入版本资源
  （ProductName muse-sync、FileVersion/ProductVersion 0.2.1、CompanyName
  Muse、FileDescription 中文、OriginalFilename），右键属性可见。
- 验证：Windows 交叉编译 PE32+ GUI 成功，.rsrc 段含图标与版本字符串，
  仅依赖系统 DLL；Linux cargo check 通过。未真机验证托盘点击。
