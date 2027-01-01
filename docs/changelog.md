# changelog

## v0.6.2 (2027-01-02) 一键下载/安装 Muse Windows 客户端

- 官网新增 Muse 下载：首页「一键下载 Muse Windows 客户端」
  按钮（302 直达微软 CDN）与下载页 muse.html（主包+依赖包、
  复制直链、解析其他商店应用）。后端 site-api/ 轻量解析服务
  （Python 标准库）：微软商店 DisplayCatalog + FE3 SOAP 解析
  官方签名直链，只解析元数据、绝不转发文件；/api/parse、
  /api/download（302 + no-store + no-referrer、签名参数不二次
  编码）、/health；LRU 缓存+并发合并、输入/重定向白名单、
  IP 限流。线上 systemd easymuse-download + nginx /api/ 反代。
  实测 Muse 7.19.0.0 主包 227,714,195 字节、依赖
  WindowsAppRuntime 2.7.2（x64/arm64/x86）。
- 客户端主页新增「一键下载并安装 Muse」：解析最新版、按 CPU
  下载依赖包+主包（进度百分比）、SHA256 校验、Add-AppxPackage
  先依赖后主包直接安装并打开 Muse；已装则直接打开。
  内置下载器新增 http 支持（微软 CDN 签名直链为 http）。
- 验证：site-api 单测 7 过；cargo test 15 过；线上
  curl -i /api/download?file=main 返回 302 + 规范头；
  Win exe 15,829,504 字节、Linux 19,966,440 字节。
  未真机验证：客户端一键安装全流程（需 Windows 真机点一次）。

## 未发布 (2027-01-01) Muse 侧 client.py 组网修复

- 云端重启后用 `tools/client.py join` 组网失败：系统 DNS 把
  public.easymuse.cn 解析成 fake-ip（198.18.0.0/15），EasyTier
  拨不通、peer 列表只有本机。client.py 新增 resolve_peer：
  系统 DNS 给 fake-ip 或失败时改走 DoH（dns.google /
  cloudflare-dns）解析真实 IP 再交给 EasyTier。
- 网络密钥改经环境变量 ET_NETWORK_SECRET 传递，不再出现在
  easytier-core 命令行（ps 可见）；显式 `-r 15888` rpc portal，
  日志与 pid 落 ~/workspace/tools/easytier/run/。
- 实测（2027-01-01 中午，云端重启后）：client.py join 成功入网
  muse-8c9b7a1caa9d，云端 10.126.126.3；ZB-WORKS
  10.126.126.1、ZM-SMT 10.126.126.2 均为 relay(2) 经公共节点
  中继（直连仍未打通），两台 health 均 HTTP 200。

- 发布规矩（2027-01-01 用户定）：GitHub Release 每版必须写中英文改进说明，
  正文存 docs/releases/vX.Y.Z.md，流程见 docs/releasing.md。v0.5.5 已补齐
  （含未单独发 Release 的 v0.5.4 改进）。

## v0.6.1 (2027-01-01) 检查更新移到左下版本号，绿/黄点状态

- 用户截图指出主页底部「当前版本 + 检查更新」一行把主页撑出
  滚动条、不协调。检查更新改到导航栏左下版本号处：版本号前
  绿点 = 已是最新版，黄点 = 有新版（下载中/已就绪），红点 =
  检查失败，灰点 = 未检查；点击版本号文字手动检查，检查中
  文字变「正在检查…」，下载中显示「下载 N%」，有新版黄点并
  弹「发现新版」确认窗（点黄点版本号可重开弹窗）。
- 主页删除版本/检查更新行与进度条，滚动条隐藏（小窗口仍可
  滚轮滚动）；设置页「版本与更新」只显示状态点，不再放重复
  按钮。update_indicator 纯函数 + 单测覆盖绿/黄点与文案。
- 注：该 UI 改动代码已随并行发布的 v0.6.0 一并编译进包，
  v0.6.1 为其正式说明与版本号 bump。

## v0.6.0 (2027-01-01) EasyTier 内置单进程 + 权限页

- EasyTier v2.7.2 改为 git 依赖静态链接（default-features=false
  精选 features：tun/tcp-hole-punch/management-rpc/web-client/
  socks5/websocket/quic/kcp/upnp/zstd/lzo/wireguard/magic-dns/
  icmp-proxy/endpoint-discovery/extended-services/logging/
  tracing-log），进程内 InstanceManager + tokio runtime 常驻。
  不再释放/拉起 easytier-core 子进程，不再用 easytier-cli +
  rpc_portal 查设备（collect_network_infos_sync 直读，
  Local/p2p/relay(n) 映射与旧 cli JSON 一致），不再写含密钥的
  EasyMuse-et.toml。日志改 tracing subscriber 转发到日志页，
  [et] 前缀/错误识别/网卡失败重试逻辑保留。
- 精选 features 排除 faketcp/pnet：exe 不静态导入 packet.dll
  （llvm-objdump 核对），packet.dll 桩删除，没装 Npcap 不弹框。
- 仅 wintun.dll 仍内嵌释放到配置 bin/，SetDllDirectoryW 指向
  该目录；启动清理旧版释放的 core/cli/packet.dll/旧 ET toml，
  kill_orphan_core + 残留网卡等待保留。panic 改 unwind，
  ET 启停/查询 catch_unwind，core panic 不带崩 GUI。
- Windows 交叉编译攻通：windivert-sys build.rs 传 MSVC 参数 +
  反斜杠路径，tools/clang-msvc-shim.py 翻译（单段 /flag 才丢，
  -o 输出路径保持原样）；构建需 protoc。build-windows.sh 同步。
  rust-i18n 升 4.2.4（+codegen feature）解 feature unification。
- UI：Token 权限与目录外授权拆到独立「权限」页；设置页
  工作/配置目录一键打开，路径去 \\?\ 前缀，授权目录可打开。
- cargo test 14 过；Win exe 15,806,464 字节、Linux
  19,955,048 字节编译成功；Linux --serve health 实测 ok。
  未真机验证：Windows 管理员建网卡/设备页/托盘/更新重启。

## v0.5.10 (2027-01-01) 内置 HTTPS 下载避 360 拦截 + 主页检查更新按钮

- 根源：自动更新 spawn 系统 curl.exe 下载，360 安全卫士弹
  「有程序正在进行可疑操作…使用系统自带 curl 下载文件」建议
  阻止，用户更新被卡（2027-01-01 截图）。
- 新增 src/https.rs 内置 HTTPS GET 客户端（rustls ring +
  webpki-roots 证书校验）：重定向、chunked/content-length/
  close-delimited、进度回调、https_proxy 环境变量 CONNECT
  代理；不请求 gzip（更新包已压缩）。version.json 检查与
  新版下载都改走它，src/ 内再无 curl 子进程。exe 只依赖
  系统 DLL（llvm-objdump 核对），体积 12.66MB→13.55MB。
- 主页底部加当前版本 + 「检查更新」按钮（检查/下载中禁用，
  百分比进度条保留，已是最新/失败直接显示）；设置页按钮保留。
- cargo test 13 过（新增 https URL/重定向/base64 单测）；
  实测内置客户端拉 easymuse.cn/version.json + 下载 v0.5.9
  linux 包 15,312,808 字节，SHA256 与 manifest 一致；
  Win/Linux 编译成功。未真机验证：360 不再拦截、主页按钮
  点击，需用户升级后确认（注意：从旧版升到本版这一次下载
  仍由旧版的 curl 完成，可能再被 360 拦一次，点允许即可；
  之后更新不再走 curl）。

## v0.5.9 (2027-01-01) 目录外授权按目录记住，子文件不再逐个弹

- 根源：旧「允许并记住」把规则存为单个文件路径 + 单个操作
  （read/write 分开），同步文件夹时每个文件、读写各弹一次。
- 改为按目录授权：弹窗写明将记住的目录（请求路径是目录记
  本身、是文件记父目录），按钮「允许并记住此目录」；规则
  op=file 同时覆盖 read+write，目录及子目录内不再弹窗。
  exec 仍单独授权，文件授权不顺带放行命令执行；旧 any
  规则保持原义。
- 点记住时，已排队 pending 中被新目录规则覆盖的请求一并
  自动放行（记日志），不再逐个点。
- 启动时 normalize_rules 迁移旧规则：文件前缀扩到父目录、
  read/write 合并为 file、去重、删被更宽目录规则覆盖的
  规则，并写回配置；添加新规则时同样 normalize。
- 设置页授权列表显示中文操作说明（含子目录和文件）。
- cargo test 11 过（新增 dir_rule_covers_subfiles）。

## v0.5.8 (2027-01-01) 电脑控制：截屏 + 鼠标键盘

- 新增最高档 Token 权限「电脑控制」(scope=control, rank 4)：
  GET /screen、GET /screenshot?max_width=（PNG，X-Screen-*
  响应头给虚拟屏范围/光标位置）、POST /mouse
  （move/click/double_click/drag/scroll/down/up，左右中键）、
  POST /keyboard（type Unicode 文本含中文、hotkey 组合键）。
  设置页「切换权限」循环只读→读写→执行→电脑控制。
- 安全：新建/配对码 Token 默认只读不变；旧执行档不自动获得
  截屏/键鼠（legacy 无 scope 字段仍为 exec）；无 Token 401、
  权限不足 403；操作记日志，打字只记字数不记内容；坐标越界
  拒绝；组合键先全校验再按下，防修饰键卡住。
- Windows 原生实现（src/control.rs，GDI BitBlt+CAPTUREBLT
  截屏、SendInput 键鼠、线程级 Per-Monitor-V2 DPI 保证截屏
  像素与鼠标坐标一致；png crate 编码）。Linux 返回 501。
- tools/client.py 新增 screen/screenshot/click/move/
  double_click/scroll/type/key 命令。cargo test 10 过；
  权限门控本地实测（401/403/放行）；Win/Linux 编译成功。
  未真机验证：截屏内容、点击落点、中文输入需用户升级后确认。

## v0.5.7 (2027-01-01) 更新下载显示百分比

- 自动更新下载时实时显示百分比 + 已下载/总大小（主页进度条，
  设置页「版本与更新」同文案）；curl 改 spawn 后轮询 .part
  文件大小，总大小取 version.json 的 size，校验期间显示 100%，
  size 缺失时退化为只显示已下载 MB。下载中界面 200ms 重绘。

## v0.5.6 (2027-01-01) 设备页显示系统类型

- 设备卡片虚拟 IP 后标系统类型：Windows / Linux / macOS /
  Muse云端。EasyTier peer 列表无 OS 字段，系统类型编码进
  组网主机名后缀「name [Windows]」广播，设备页解析显示、
  名字本身不带后缀。自定义主机名同样加后缀；未设主机名时
  取本机名（COMPUTERNAME/HOSTNAME//etc/hostname）再加后缀。
- 旧版设备无后缀：本机按当前系统、PublicServer 标
  Linux（公共节点）、muse-cloud 标 Muse云端，其余标
  未知系统（升级后自动显示）。tools/client.py 云端主机名
  改为 muse-cloud [Muse云端]。

## v0.5.5 (2027-01-01) 修 TUN 网卡残留 Failed to create adapter

- 根源：停止组网只 kill 不 wait，easytier-core 进程与 wintun
  网卡 EM_xxx 还在释放中就重启，新 core 创建同名适配器失败
  （日志 Failed to create adapter），组网无虚拟 IP；EasyMuse
  异常退出时孤儿 core 也会占着网卡。
- 停止改为 kill + 等待进程退出（锁外等待，不冻界面/日志）。
- 启动前清理：杀掉配置 bin 目录下残留的孤儿 easytier-core
  （用户自己的 easytier 不动），等旧 EM_xxx 适配器消失
  （netsh 轮询，最多约 8 秒）再拉起 core；启动中防重入。
- 仍报 Failed to create adapter 时自动重试最多 3 次
  （2/4/6 秒退避，每次先停旧 core 并等网卡释放），
  TUN 就绪后重试计数清零。
- 更新重复下载修复：已下载且大小/SHA256 校验通过的更新包
  （含上次运行留下的文件与完整的 .part）直接复用跳过下载，
  点「稍后」/重启/重复检查不再重下；Ready 状态跨检查保留；
  版本比较规范化（v 前缀、后缀、等长补零、非法版本不算新），
  同版本绝不重复下载；已是最新时清理 updates/ 里旧版本包。
- 更新 .old 不再落在运行目录：旧版备份改存
  %APPDATA%\EasyMuse\updates\EasyMuse.old，启动后后台重试
  清理（旧进程未退出时单次删除会失败、.old 永久残留），
  运行目录里旧版本留下的 .old 一并清掉。

## v0.5.4 (2027-01-01) Muse 创建网络 + 单实例 + 托盘恢复修复

- 流程反转：Muse 创建网络发配对码、PC 导入加入。配对码新增
  role 字段；role="muse" 的码 PC 导入后采用码中 Token（默认
  只读，已提升过同 Token 则保留权限），Muse 已在同一网络，
  无需再把配对码发回。role="pc"/旧码行为不变（只导入网络
  身份，本机 Token 不变）。主页按钮「一键开局」改「创建网络」，
  导入卡片改「加入网络（导入配对码）」；官网三步、复制提示、
  agent.txt、README 中英文同步新流程。tools/client.py 新增
  create 命令生成 Muse 侧配对码（--join 同时组网等待）。
- 单实例防多开：Windows 命名互斥体，重复启动把已有窗口带到
  前面后退出；Linux 配置目录 PID 锁（ stale 自动清理）。
  自动更新重启带 --after-update 等旧进程释放锁。
  EASYMUSE_ALLOW_MULTI=1 可绕过（仅测试）。
- 托盘恢复窗口修复：双击托盘/菜单「打开」此前只发 egui
  viewport 命令，窗口隐藏时 eframe 不跑 update、命令不生效，
  主界面出不来。改为 Win32 原生 ShowWindow(SW_SHOW/RESTORE)+
  前置，同时置标志让 update 重新同步 egui 可见状态；托盘
  打开请求记入日志便于排查。单实例二次启动同样 SW_SHOW。

## v0.5.3 (2027-01-01) 导入配对码（多电脑同网）

- 主页新增「导入配对码」：粘贴另一台的配对码（容忍前后带
  聊天文字）加入它的网络，解决网络名/密钥随机生成、第二台
  无法同网的问题。导入只取网络名/网络密钥/节点；配对码里的
  Token/端口属于来源机器，本机 Token 不覆盖（无 Token 时生成
  只读），静态虚拟 IP 清空改 DHCP 防冲突。
- 导入后自动（原组网先停）以新网络重新组网，并生成本机
  配对码，复制发给 Muse 即可连这台；输入框随即清空。
- 解析校验：非法字符/截断/非 JSON/缺网络名密钥均明示错误。
  cargo test 6 过（新增配对码解析往返与容错）。

## v0.5.2 (2027-01-01) 修 packet.dll 缺失弹窗卡死

- 根源：官方 easytier-core/cli 全量版静态导入 packet.dll
  （pnet winpcap 后端），无 Npcap 的机器上 Windows 弹模态
  「找不到 packet.dll」系统错误框，进程起不来；设备页未组网
  时也每 3 秒查一次 peer，弹窗堆叠、界面未响应。
- 内嵌自写 packet.dll 兼容桩（tools/packet-stub.c，MIT，2KB，
  导出与 core/cli 导入的 11 个 Packet* 函数一致）：系统无真
  packet.dll（System32 / System32\Npcap）时才释放到 bin/，
  有 Npcap 时不遮蔽、并清掉旧桩。桩报告空适配器列表、打开
  适配器优雅失败，TUN 组网与 peer 查询不受影响。
- 启动 SetErrorMode(SEM_FAILCRITICALERRORS|SEM_NOOPENFILEERRORBOX)，
  子进程继承，不再弹模态缺 DLL 对话框。
- 设备页：未组网不查询；查询单飞；easytier-cli 5 秒超时终止，
  不阻塞界面。

## 未发布 (2027-01-01) SEO

- 官网补 meta description/keywords/canonical、Open Graph、Twitter
  Card、SoftwareApplication 结构化数据（JSON-LD）；新增
  robots.txt 与 sitemap.xml，已部署并公网验证。
- GitHub 仓库更新 description、homepage（easymuse.cn）与 topics
  （ai-agent/muse/easytier/mcp/remote-access 等 12 个）。

## 未发布 (2027-01-01) 图标统一与签名准备

- 图标统一：exe 资源、托盘、窗口共用蓝色同步箭头图标（原有）；
  从 EasyMuse.ico 提取 256px logo.png，官网页眉 logo 与 favicon、
  GitHub README 头图统一使用同一图标，删官网字母 E 占位 logo。
- SignPath 免费开源签名核查：方向可行但暂不直接申请——需先补
  GitHub Actions 可验证构建、第三方许可声明、MFA、项目声誉积累；
  差距清单与申请流程见 docs/signing.md。官网/README 已加
  Code signing policy 章节与隐私声明（当前未签名如实标注）。

## 未发布 (2027-01-01) 开源脱敏与双语 README

- 全历史敏感信息扫描：无 Token/密钥/配对码/个人邮箱入仓（配对凭据文件在 .gitignore，从未被跟踪）；清理文档中的示例网络名、服务器主机名、社区节点 IP 与个人称呼。
- README 中英文双语；官网/agent.txt 补 GitHub 源码链接。

## v0.5.1 (2027-01-01) P0/P1 安全收紧（外部审查者定稿方案）
- 路径 canonicalize 后判界：符号链接/junction 指向工作目录外
  不再绕过授权（实测 403）；记住的规则同样按 canonical 前缀判。
- /health 未鉴权只回 {"ok":true}，不再泄露工作目录/绑定 IP；
  鉴权后回版本/scope/工作目录。
- Token 分 scope 只读/读写/执行，新建与配对码 Token 默认只读，
  设置页「切换权限」逐档提升，执行档明示等于完全控制；
  旧配置无 scope 字段的 Token 保持原权限（exec）不打断现有配对。
- Host 头校验（IP/localhost）防 DNS rebinding；写文件黑名单：
  自身配置目录与 exe 本体不可经 API 覆盖。
- agent.txt 补齐：连通性现实（云端 UDP/代理打洞常不通、无中继
  兜底）、卸载与撤销、exec 等于完全控制、默认工作目录风险、
  哈希同源说明、配对码聊天留存提醒、Token 三档默认只读。
- 品牌写法 EasyMuse.cn（官网标题/页脚、窗口标题、health app）。
- 开源/发布者身份/代码签名待用户拍板，未做。
- 实测：cargo test 5 过；headless 实测 health 鉴权、符号链接
  逃逸 403、坏 Host 403、配置黑名单 403、只读 Token 写/exec 403。

## site 安全审查应对 (2027-01-01)
- 外部审查者反馈 agent.txt 中文乱码、发布者/签名/哈希/权限无法核实，
  拒绝下载加入。根源：响应头 Content-Type: text/plain 无 charset。
- agent.txt 重写为 UTF-8 明文可审查版（带 BOM）：先审查再决定、
  未签名明示、v0.5.0 双平台 SHA256、权限边界、配对码=凭据与
  作废重生成方法；nginx 给 .txt 加 charset=utf-8。
- 官网新增「安全与核查」区：SHA256SUMS 链接与哈希、未签名说明、
  源码构成（Rust + EasyTier v2.7.2）、权限边界、配对码警告。

## v0.5.0 (2027-01-01)
- 全面优化（用户要求）：界面细节美化（大圆阴影/光晕环、节点卡描边、
  导航选中加粗、日志等宽字体卡片）；日志页一键复制 + 检测更新 + 清空，
  只渲染最近 200 行。
- 检查更新 + 自动下载 + 确认后自动重启：启动时后台查
  https://easymuse.cn/version.json，有新版自动下载到配置目录 updates/
  并 sha256 校验（自带 SHA-256 实现，测试向量覆盖），弹窗确认后
  替换 exe（旧版改 .old，下次启动清理）并自动重启；设置页「版本与
  更新」行与日志页均可手动检测。HTTPS 走系统 curl，不链接 TLS 栈。
- 配置统一到统一目录，不再放运行目录：Windows %APPDATA%\EasyMuse、
  Linux ~/.config/easymuse（XDG_CONFIG_HOME 优先）；EasyMuse.json、
  bin/（释放的 easytier-core/wintun/TOML）、updates/ 都在里面。
  旧版运行目录 EasyMuse.json 首次启动自动迁移（本地实测：旧端口
  配置迁入新目录并生效）。默认工作目录仍是程序所在目录。
- 修切主页卡顿：is_admin 原每帧拉起 net session 进程，改 OnceLock
  缓存；主页状态单次加锁快照；visuals 只设置一次；重绘 500ms->1s；
  网卡扫描 ipconfig 改自适应（无虚拟 IP 时 3s、有后 15s）。
- 官网改大气简洁：大标题 + 下载按钮 + 三步 + 一键复制，删啰嗦说明；
  一键复制提示写清楚（外部审查者看不懂原句）：「请访问
  https://easymuse.cn/agent.txt，按里面的说明帮我下载 EasyMuse，
  并加入我发给你的配对码网络。」agent.txt 开头同步写明 Muse 的任务。
  新增 version.json 更新清单，下载链接带 v0.5.0 版本号。
- 新增「设备」页：同网络设备列表（主机名/虚拟 IP/延迟/连接方式
  本机·直连·中继），3 秒后台刷新。内嵌官方 easytier-cli v2.7.2
  （Win xz +2.0MB、Linux +2.4MB，sha256 记录于 pack-assets 输出），
  TOML 开 rpc_portal 127.0.0.1:15888 仅本机查询；cli JSON 格式已对
  云端 core 实测（hostname/ipv4/lat_ms/cost/tunnel_proto）。
- 默认网络名加长防重复：muse-<6位> 改 muse-<12位十六进制>。
- cargo test 5 过（新增 sha256 向量、版本比较）；Win exe 12,572,160
  字节、Linux 15,269,520 字节。未真机验证更新重启与界面观感。

## v0.4.5 (2027-01-01)
- 修虚拟网卡名不生效（实机为 et_1）：dev_name 原写 TOML 顶层被
  easytier-core 静默丢弃，须放 [flags] 段。已用内嵌 core 实测
  归一化配置日志：[flags] 下 dev_name = "EM_<suffix>" 生效，
  顶层无此行。网卡名 EM_<网络名后缀>。

## v0.4.4 (2027-01-01)
- 文案统一：删除旧称呼类字样，界面/README/
  官网统一只写 Muse（如「组网中，复制配对码发给 Muse」）。

## v0.4.3 (2027-01-01)
- 官网下载缓存修复：downloads 原 expires 1h+Cache-Control public，
  浏览器/代理 1 小时内下到旧版。改 no-cache must-revalidate，
  产品页下载链接带版本号文件名 EasyMuse-v0.4.3.exe 等。
- 设置页参照截图改列表式：设置项一行一条，左侧标题+说明、
  右侧开关/值/控件，干净分隔线，分组 通用/Token/目录外授权/
  本地代理/EasyTier 高级。
- 新增真开关：自动组网（应用打开时自动启动 EasyTier，已有
  网络名才启动）、显示日志页（导航显隐日志，关时自动切回设置）。
  配置 auto_start/show_log，serde default 兼容旧 EasyMuse.json。
- 通用组加工作目录/监听地址/版本行（右侧值）。

## v0.4.2 (2027-01-01)
- 修导航图标豆腐块：⌂/☰ 在微软雅黑下不显示，导航改纯文字
  主页/设置/日志；管理员提示 ⚠ 符号一并去掉。
- 修已连接误报启动问题红框：et_error 触发条件含 "tun"，
  INFO 行 tun device ready 被当错误。改 INFO 行不触发、
  只认 error/failed/permission denied，TUN 就绪清错误，
  已连接时不显示红框。
- 修主页底部状态截断：主页内容套 ScrollArea 纵向滚动。
- 设置页输入框加明显边框+浅灰背景（原白底无边框看不见）。

## v0.4.1 (2027-01-01)
- 修启动报错 `error: unexpected argument '--config' found`：v0.3.1 换
  全量 easytier-core 后仍沿用 mini 的 `--config <TOML>`，全量 core
  只认 `-c/--config-file <TOML>`（内嵌 core --help 实测）。改
  `--config-file` 拉起，TOML 内容不变。Win+Linux 编译部署 easymuse.cn。
- 修设置页输入框被截断挤压：标签上置、输入框全宽
  （desired_width INFINITY），窗口默认加宽 520 -> 640、最小 560。

## v0.4.0 (2027-01-01)
- 界面改版（用户参照简单干净的大圆状态界面，现界面啰嗦丑）：
  左侧导航主页/设置/日志，主页大圆状态（灰未连接播放键/橙组网中/
  蓝已连接暂停键，点击启停）、已连接时长、当前节点卡片
  （public.easymuse.cn + 虚拟 IP + 网络名/端口）、复制配对码与
  一键开局大按钮；Token/授权规则/代理/EasyTier 高级收进设置页。
- 修日志没显示、虚拟网卡没建无提示：easytier-core stdout/stderr
  捕获进日志页（[et] 前缀，原 Stdio::null 全吞）；启动失败/进程
  退出原因明示主页红字；非管理员主页强提示横幅；TUN 检测看门狗
  20s 无虚拟 IP 明示原因（非管理员/节点不可达）。
- 虚拟网卡名 EM_<网络名后缀>（用户定，如 muse-<suffix> -> EM_<suffix>），
  TOML dev_name 设置。
- build.rs llvm-rc 候选改工具链优先（系统 llvm-rc 缺 windows.h
  曾导致图标/版本资源丢失警告）。Win+Linux 编译部署 easymuse.cn。

## v0.3.1 (2027-01-01)
- 换全量 easytier-core 试 TCP 打洞：mini 编译期裁掉 TCP 打洞
  （配置开不了），云端 UDP 出站被拦（开关开了仍 EPERM，外部审查者
  同样），UDP 打洞走不通，只能中继。用户决定搞全量试 TCP 打洞。
- 内嵌官方 easytier-core v2.7.2 XZ 压缩：Win core.exe
  23,733,760 -> xz 6,840,504，EasyMuse.exe 5,624,832 ->
  10,486,272（约 10.5MB）；Linux core 7,913,460（UPX 包，xz
  7,912,992 几乎不压缩），EasyMuse-linux-x86_64 12,772,504。
  sha256: core.exe e0b4c1fd...（与 v0.2.0 记录一致），
  core-linux f49cfa54...，wintun.dll e5da8447... 不变。
- 释放文件名改 easytier-core.exe / easytier-core（旧 mini 文件
  留在 .EasyMuse-bin 不影响）；sidecar 优先 core。TOML 不变，
  TCP 打洞默认开。产品页更新 v0.3.1 并部署 easymuse.cn
  downloads（SHA256SUMS 同步）。cargo test 3 过，Win PE32+ GUI
  .rsrc 图标/版本 0.3.1 在。未真机验证 TCP 打洞直连。

## v0.2.2 (2027-01-01)
- 修一直弹黑框：muse-sync 是 GUI 子系统 exe（无自有控制台），子进程
  ipconfig（每 3 秒重扫虚拟 IP，主因）/ net session / cmd /C /
  easytier 拉起都没隐藏窗口。加统一 no_window() 给全部子进程加
  CREATE_NO_WINDOW (0x08000000)。
- 体积剥离 27.6MB -> 5.6MB：用户印象对了，官方有 core-only 精简版
  easytier-mini（EasyTier/easytier-mini 仓库发版，源码在主仓库
  easytier-contrib/easytier-mini）。只保留组网必需：TCP/UDP 隧道、
  TUN、UDP 打洞/STUN、DHCP IPv4、AES-GCM、smoltcp、ICMP 代理；
  裁掉 web 管理端/embed（本就是独立 easytier-web 二进制、从未进
  core）、cli、WireGuard/VPN portal、WebSocket、QUIC、KCP、
  FakeTCP、魔法 DNS、SOCKS5、zstd/lzo 压缩、UPnP、端点发现/DERP、
  DHCPv6、TCP 打洞。tokio 仍在里面（无 no-tokio 版），
  easytier-ffi 是 cdylib、体积同量级，不采用；UPX 不用（杀软误报
  风险），改 XZ 压缩嵌入、首次组网时解压释放，释放出的仍是官方
  二进制原样。
  体积对比：全量 easytier-core.exe 23,733,760 -> easytier-mini.exe
  5,566,464 -> XZ 嵌入 1,978,920；muse-sync.exe 27,608,064 ->
  5,624,832。mini v2.7.2 windows 包 sha256 与官方 SHA256SUMS 一致
  (zip 8c0286b3...)，easytier-mini.exe sha256
  cf67b3645ca4b83932bf9e62a035c374883b04799f7117fe318c3773bb360ad8，
  wintun.dll 不变 e5da8447...。assets 二进制与 .xz 均不入 git，
  换版后跑 tools/pack-assets.py 并更新 src/main.rs 原始长度常量。
- mini 只认 --config <TOML>：组网时生成 .muse-sync-bin/muse-sync-et.toml
  （含网络密钥，与 muse-sync.json 同信任级）再拉起；同目录放全量
  easytier-core.exe 作 sidecar 时同一 TOML 也能用。
- 验证：cargo test 3 过（XZ 往返、TOML dhcp/静态 IP 生成）；Linux 版
  easytier-mini 用同一 TOML 格式实测加入测试网络、TCP 隧道连公共
  节点、DHCP 分到 10.x.x.x（云端容器无 TUN 权限、地址没
  落到网卡，属已知限制，PC 管理员运行不受影响）；Windows 交叉编译
  PE32+ GUI 5,624,832 字节，版本资源 0.2.2，仅系统 DLL。
  未真机验证：黑框是否消失、mini 在 PC 上建 TUN 组网。

## v0.2.0 (2027-01-01)
- EasyTier 一键开局：easytier-core.exe + wintun.dll 用 include_bytes 嵌入
  muse-sync.exe 单文件（约 27MB），启动组网时释放到同目录 .muse-sync-bin/，
  不再需要可选包/同目录放文件。嵌入二进制来自官方 v2.7.2，
  sha256: easytier-core.exe e0b4c1fdb1041e179235451ad6433d691e4b2978e87e8c762db48cb7baa747a9，
  wintun.dll e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce。
  assets/ 二进制不入 git（.gitignore），重编前从官方 release 放回 assets/。
- GUI「EasyTier」页改一键开局：用户填网络名（空则自动 muse-xxxxxx），
  点按钮自动生成 ET 密钥、预置节点 tcp://<community-node>:11010、启动组网，
  并生成一行配对码 muse-sync://pair/<base64url(JSON)>（含网络名+ET密钥+
  节点+Token+端口）可复制，发给 Muse粘贴即可加入。高级字段保留可改。
- 非管理员运行时 GUI 黄字提示右键以管理员身份运行（建虚拟网卡需要）。
- 服务/代理改为虚拟 IP 监听器：每 3 秒重扫，组网后新虚拟 IP 自动绑上，
  不用重启 muse-sync。绑定范围增加 EasyTier 10.126.126/24（实测 DHCP 段）。
- Muse 侧 client.py 新增 pair/join：粘贴配对码解码存 .pair.json(0600)，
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
- Muse 侧 tools/client.py。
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

## v0.3.0 (2027-01-01)
- 重命名 muse-sync -> EasyMuse（exe/GUI/托盘/资源/配对码 EasyMuse://pair/配置 EasyMuse.json）
- Linux 版：内嵌 easytier-mini-linux（官方 v2.7.2, sha256 5583db08e9b96a2b5c0ca5c9a6e1a39c1a5c16621db272d0a6a146bb4fc165da），单文件
- 默认公共节点改 tcp://public.easymuse.cn:11010（自建 easytier-mini 公共节点，disable_relay_data 只发现不转发流量，systemd easymuse-public 自启）
- 静态产品页 site/index.html 部署 https://easymuse.cn（/www/wwwroot/easymuse.cn），含 Win/Linux 下载与一键复制 agent 说明
