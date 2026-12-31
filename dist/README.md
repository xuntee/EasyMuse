# muse-sync

Rust 小工具（参考 QCCOM 的 egui 单文件形态）：任务栏托盘 + 小窗口，没有大黑框。
蕊蕊通过它读写你电脑文件、执行命令、转发本地服务（MCP），不用每次复制文件。

## 用法

1. 把 `muse-sync.exe` 放到你想当工作目录的文件夹（**默认工作目录 = 程序所在目录**），双击运行。
2. 首次自动生成 Token，窗口「授权」页可添加/删除 Token；把 Token 发给蕊蕊一次。
3. 关闭窗口 = 最小化到托盘；托盘图标右键「打开 / 退出」。
4. 组网二选一：
   - **EasyTier 一键开局（推荐，一个文件）**：核心已内置在 muse-sync.exe 里。
     右键**以管理员身份运行**，到「EasyTier」页填一个网络名（自己定），
     点「一键开局」，把生成的一行配对码发给蕊蕊，她粘贴即可加入同一网络。
     组网后虚拟 IP 自动绑上，不用重启。
   - Tailscale：已装的话 muse-sync 自动绑 `100.x` IP，不用配置。

## 权限模型

- **工作目录内**：文件读写、执行命令直接放行。
- **工作目录外**：弹窗授权——允许一次 / 允许并记住 / 拒绝。记住的规则在「授权」页可删除。
- 只监听虚拟网卡 IP（Tailscale `100.64/10`、EasyTier `10.144.144/24`）+ 本机 `127.0.0.1`，**不绑 0.0.0.0**，公网/局域网连不上。
- 每个请求必须带 Token（`X-Muse-Token` 头），错 Token 401。

## 本地代理（MCP 等）

「代理」页配置 TCP 转发，默认一条：`27183 -> 127.0.0.1:27182`（Fusion MCP）。
蕊蕊连虚拟 IP 的 27183 就等于连你本机 27182，其它只支持本地访问的 MCP/服务同理加一条。
代理只绑虚拟网卡+本机；增删 1 秒内生效。

## 接口（蕊蕊侧 tools/client.py）

- `GET /health`
- `GET /list?path=`、`GET /read?path=`、`PUT /write?path=`（相对路径以工作目录为根）
- `POST /exec` JSON `{command, cwd, timeout_secs}`

## 配置

程序同目录 `muse-sync.json`：端口（默认 27185）、工作目录（空=程序目录）、
Token 列表、已记住授权规则、代理列表、EasyTier 网络名/密钥/节点。
GUI 里改的都会存这里。

## EasyTier 集成方式说明

评估过把 easytier-core 作为 Rust crate 嵌入：依赖重（tokio 全家桶）、体积和编译时间大、
API 不稳定。v0.2.0 起改把官方 `easytier-core.exe`（v2.7.2）+ `wintun.dll` 用
include_bytes 嵌入 muse-sync.exe（单文件约 27MB），启动组网时释放到
`.muse-sync-bin/` 再拉起。assets/ 二进制不入 git，重编前从官方 release 放回。
