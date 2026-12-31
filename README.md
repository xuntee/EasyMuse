# EasyMuse

Rust 小工具（参考 QCCOM 的 egui 单文件形态）：任务栏托盘 + 小窗口，没有大黑框。
Muse 通过它读写你电脑文件、执行命令、转发本地服务（MCP），不用每次复制文件。

## 用法

1. 把 `EasyMuse.exe` 放到你想当工作目录的文件夹（**默认工作目录 = 程序所在目录**），双击运行。
2. 首次自动生成 Token，窗口「授权」页可添加/删除 Token；把 Token 发给 Muse一次。
3. 关闭窗口 = 最小化到托盘；托盘图标右键「打开 / 退出」。
4. 组网二选一：
   - **EasyTier 一键开局（推荐，一个文件）**：核心已内置在 EasyMuse.exe 里。
     右键**以管理员身份运行**，到「EasyTier」页填一个网络名（自己定），
     点「一键开局」，把生成的一行配对码发给 Muse，粘贴即可加入同一网络。
     组网后虚拟 IP 自动绑上，不用重启。
   - Tailscale：已装的话 EasyMuse 自动绑 `100.x` IP，不用配置。

## 权限模型

- **工作目录内**：文件读写、执行命令直接放行。
- **工作目录外**：弹窗授权——允许一次 / 允许并记住 / 拒绝。记住的规则在「授权」页可删除。
- 只监听虚拟网卡 IP（Tailscale `100.64/10`、EasyTier `10.144.144/24`）+ 本机 `127.0.0.1`，**不绑 0.0.0.0**，公网/局域网连不上。
- 每个请求必须带 Token（`X-Muse-Token` 头），错 Token 401。

## 本地代理（MCP 等）

「代理」页配置 TCP 转发，默认一条：`27183 -> 127.0.0.1:27182`（Fusion MCP）。
Muse 连虚拟 IP 的 27183 就等于连你本机 27182，其它只支持本地访问的 MCP/服务同理加一条。
代理只绑虚拟网卡+本机；增删 1 秒内生效。

## 接口（Muse 侧 tools/client.py）

- `GET /health`
- `GET /list?path=`、`GET /read?path=`、`PUT /write?path=`（相对路径以工作目录为根）
- `POST /exec` JSON `{command, cwd, timeout_secs}`

## 配置

统一配置目录（不在运行目录）：Windows `%APPDATA%\EasyMuse`、
Linux `~/.config/easymuse`。`EasyMuse.json`（端口默认 27185、工作目录
空=程序目录、Token、授权规则、代理、EasyTier 网络名/密钥/节点）、
`bin/`（释放的 easytier-core）、`updates/`（自动下载的新版）都在里面。
旧版运行目录的 EasyMuse.json 首次启动自动迁移。
启动自动检查更新（easymuse.cn/version.json），有新版自动下载校验，
弹窗确认后自动重启到新版。

## EasyTier 集成方式说明

v0.3.1 起内嵌官方全量 `easytier-core`（v2.7.2，支持 TCP 打洞；mini
编译期裁掉 TCP 打洞，云端 UDP 又被拦，UDP 打洞走不通，故换回全量
试 TCP 打洞直连）+ `wintun.dll`，XZ 压缩嵌入单文件
（Windows 约 10.5MB，Linux 约 12.8MB），启动组网时解压释放到
配置目录 `bin/` 并生成 TOML 配置拉起。assets/ 二进制不入 git，
重编前从官方 EasyTier release 放回 assets/（easytier-core.exe /
easytier-core-linux / wintun.dll）并跑 `tools/pack-assets.py`，
交叉编译用 `tools/build-windows.sh`。
