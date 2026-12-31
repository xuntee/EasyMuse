<p align="center"><img src="assets/logo.png" width="128" alt="EasyMuse"></p>

# EasyMuse.cn

[中文](#中文) · [English](#english) · [Website / 官网](https://easymuse.cn) · [Releases](https://github.com/xuntee/EasyMuse/releases)

## 中文

EasyMuse 是一个 Rust 编写的单文件小工具：任务栏托盘 + 简洁窗口，让你的 Muse 通过虚拟网络安全地访问本机文件、执行命令、截屏并操作鼠标键盘（电脑控制档，Windows），并转发只支持本地访问的服务（如 MCP），不用反复复制文件。

### 快速开始

1. 从 [easymuse.cn](https://easymuse.cn) 下载对应平台版本。
2. 把程序放到想作为工作目录的文件夹，运行它（Windows 需右键「以管理员身份运行」以创建虚拟网卡）。
3. 把官网的一句话发给你的 Muse：它创建网络并把配对码发给你，你在主页「加入网络（导入配对码）」粘贴即可，Muse 随即能操作（Token 默认只读，在「权限」页逐档提升）。配对码包含凭据，请勿公开分享。
   多台电脑同网：每台粘贴 Muse 的同一配对码即可。也可以反过来：点主页大圆「创建网络」，复制配对码发给 Muse 加入；第二台粘贴第一台的配对码加入同一网络（本机 Token 不变，导入后复制本机配对码发给 Muse）。
4. 关闭窗口会最小化到托盘；托盘菜单可重新打开或退出。程序单实例运行，重复双击只会把已有窗口带到前面，不会多开。

### 权限模型

- Token 分四档：只读 / 读写 / 执行 / 电脑控制。新建与配对码 Token 默认只读，在「权限」页逐档提升；执行档等于完全控制本机，电脑控制档另加截屏与鼠标键盘（仅 Windows），旧执行档不会自动获得，请谨慎授予。
- 工作目录内按 Token 权限放行；目录外操作弹窗授权（允许一次 / 允许并记住 / 拒绝），记住的规则可删除。
- 路径经 canonicalize 判界，符号链接逃逸会被拒绝。
- API 只监听虚拟网卡 IP 与 `127.0.0.1`，不绑 `0.0.0.0`；每个请求必须带 Token，未鉴权 `/health` 只返回 `{"ok":true}`。
- 本地代理把虚拟网端口转发到本机服务（如 Fusion MCP），只绑虚拟网卡与本机。

### 配置与更新

配置统一放在 Windows `%APPDATA%\EasyMuse` 或 Linux `~/.config/easymuse`，不在运行目录。启动时检查 easymuse.cn 的新版，自动下载并校验 SHA256，弹窗确认后替换并自动重启。

### 安全说明

- 本项目为个人开源项目（MIT），二进制目前未做代码签名，请下载后对照官网公布的 SHA256SUMS 校验，并审查源码后再运行。
- 内置官方 EasyTier v2.7.2 库（静态链接、单进程）创建虚拟网卡，不再释放 easytier-core/cli 子进程；仅 wintun.dll 驱动接口文件释放到配置目录；公共节点 `public.easymuse.cn` 只做发现、不转发数据。
- 不要把配对码、Token、网络密钥提交到仓库或公开渠道；泄露后请删除旧 Token 并重新创建网络生成新配对码。

### 接口（Muse 侧 `tools/client.py`）

- `GET /health`
- `GET /list?path=`、`GET /read?path=`、`PUT /write?path=`
- `POST /exec`，JSON `{command, cwd, timeout_secs}`
- 电脑控制档（Windows）：`GET /screen`、`GET /screenshot?max_width=`（PNG，`X-Screen-*` 响应头给虚拟屏范围）、`POST /mouse`（click/move/double_click/drag/scroll/down/up）、`POST /keyboard`（type 文本 / hotkey 组合键）；坐标为虚拟屏物理像素

### 构建

EasyTier 以 git 依赖（tag v2.7.2）静态链接进单文件，构建需 protoc（easytier-proto 代码生成）。assets/ 二进制不入 git：重编前从官方 EasyTier release 取 wintun.dll 放回 assets/，跑 `tools/pack-assets.py`，再 `cargo build --release`（Windows 交叉编译见 `tools/build-windows.sh`，含 windivert 的 MSVC 参数翻译 shim `tools/clang-msvc-shim.py`）。

## English

EasyMuse is a small single-file Rust tool — system tray plus a clean window — that lets your Muse securely reach local files, run commands, and forward localhost-only services (such as MCP servers) over a virtual network, without copying files back and forth.

### Quick start

1. Download your platform build from [easymuse.cn](https://easymuse.cn).
2. Put the program in the folder you want as the working directory and run it (on Windows, run as administrator so it can create the virtual NIC).
3. Send the one-liner from the website to your Muse: it creates the network and sends you a pairing code; paste it into "加入网络（导入配对码）/ Join network" on the home page and Muse can operate right away (token defaults to read-only; promote it in Settings). The pairing code contains credentials — never share it publicly.
   Multiple machines: paste Muse's same code on each machine. The reverse also works: click the big circle ("创建网络 / Create network"), copy the pairing code to your Muse to join; a second machine pastes the first machine's code to join the same network (local token stays; then copy this machine's own code to Muse).
4. Closing the window minimizes to the tray; use the tray menu to reopen or quit. Single-instance: launching again just brings the existing window to front.

### Permission model

- Tokens have four scopes: read-only / read-write / execute / computer control. New and pairing-code tokens default to read-only and are promoted step by step in Settings; execute means full control of the machine, and computer control additionally allows screenshots and mouse/keyboard input (Windows only) — existing execute tokens are not upgraded automatically. Grant carefully.
- Inside the working directory, access follows the token scope. Outside it, a dialog asks for approval (allow once / allow and remember / deny); remembered rules can be removed.
- Paths are canonicalized before boundary checks, so symlink escapes are rejected.
- The API listens only on virtual-NIC IPs and `127.0.0.1`, never `0.0.0.0`. Every request needs a token; unauthenticated `/health` returns only `{"ok":true}`.
- The local proxy forwards virtual-network ports to localhost services (e.g. Fusion MCP), bound to the virtual NIC and localhost only.

### Config & updates

Config lives in `%APPDATA%\EasyMuse` on Windows or `~/.config/easymuse` on Linux, not in the run directory. On startup it checks easymuse.cn for a new version, downloads and verifies SHA256, and after your confirmation replaces itself and restarts.

### Security notes

- Personal open-source project (MIT). Binaries are not code-signed yet; verify downloads against the published SHA256SUMS and review the source before running.
- Statically links the official EasyTier v2.7.2 library in-process (single process, no easytier-core/cli child processes; only the wintun.dll driver-interface file is released to the config directory) for the virtual NIC; the public node `public.easymuse.cn` only does discovery and does not relay data.
- Never commit pairing codes, tokens, or network secrets to a repo or public channel. If leaked, delete the old token and generate a new pairing code.

### API (Muse side: `tools/client.py`)

- `GET /health`
- `GET /list?path=`, `GET /read?path=`, `PUT /write?path=`
- `POST /exec` with JSON `{command, cwd, timeout_secs}`
- Computer-control scope (Windows): `GET /screen`, `GET /screenshot?max_width=` (PNG, `X-Screen-*` headers give the virtual-screen bounds), `POST /mouse` (click/move/double_click/drag/scroll/down/up), `POST /keyboard` (type text / hotkey); coordinates are physical pixels over the virtual screen

### Building

EasyTier is statically linked as a git dependency (tag v2.7.2); building needs protoc for easytier-proto codegen. Binaries under assets/ are not in git: before rebuilding, fetch wintun.dll from the official EasyTier release into assets/, run `tools/pack-assets.py`, then `cargo build --release` (see `tools/build-windows.sh` for Windows cross-compilation, including the windivert MSVC-flag shim `tools/clang-msvc-shim.py`).

## License

MIT. EasyTier (statically linked, tag v2.7.2) is LGPL-3.0; its
source is available at https://github.com/EasyTier/EasyTier and
the exact revision is pinned in Cargo.lock. wintun.dll is from
the official EasyTier release (Wintun, WireGuard LLC).


## Code signing policy

当前版本未签名。项目已开源（MIT），正在按 SignPath Foundation 免费开源签名条件准备申请，申请材料与差距清单见 [docs/signing.md](docs/signing.md)；获批前请校验 SHA256 并审查源码。

- Committers and reviewers: [xuntee](https://github.com/xuntee)
- Approvers: [xuntee](https://github.com/xuntee)
- Privacy policy: This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

Currently unsigned. The MIT-licensed project is preparing an application under the SignPath Foundation free open-source signing program; see [docs/signing.md](docs/signing.md) for the application checklist and gaps. Until approved, verify SHA256 and review the source before running.
