# EasyTier 内置单进程评估 (2027-01-01)

问题：现在 EasyMuse.exe + 释放的 easytier-core.exe 两个进程，
能不能把 EasyTier 以库/DLL 形式内置、单进程运行？

## 结论

可行，官方就是这么做的（easytier-gui 直接链接 easytier 库；
easytier-ffi 提供 C ABI）。推荐路线不是单独 DLL 文件，而是
Rust 库静态链接进 EasyMuse.exe：一个 exe、一个进程，
不再释放 easytier-core.exe / easytier-cli.exe。
wintun.dll 仍是运行时动态加载的驱动接口库，保留内嵌释放
（或放 exe 同目录），这是唯一剩下的外部文件。

## 实测证据

- crates.io 上的 easytier 停在 2.0.3（2024-10），必须用 git
  依赖锁定 tag v2.7.2（与现内嵌 core 同版本，commit 2d5d1c9e）。
- 最小 PoC（独立 crate，default-features=false + 精选 features：
  tun/tcp-hole-punch/management-rpc/web-client/socks5/websocket/
  quic/kcp/upnp/zstd/lzo/wireguard/magic-dns/icmp-proxy/
  endpoint-discovery/extended-services/logging/tracing-log）：
  - Linux release 编译通过（约 7 分钟，11MB，opt-z+lto+strip），
    仅依赖 libc/libm/libgcc_s。
  - 进程内 run_network_instance 启动实例、DHCP 分到虚拟 IP、
    collect_network_infos_sync 读回 peer/my_node、
    delete_network_instances 干净停止，全部实测通过（no_tun）。
  - 构建需要 protoc（protobuf 代码生成），已装到
    ~/workspace/tools/.toolchain/protoc。
- API 对应关系（替换现有子进程逻辑）：
  - 启动：TomlConfigLoader::new_from_str(现有 easytier_toml())
    + NativeInstanceManager::run_network_instance（同步返回 Uuid，
    实例在 tokio runtime 上跑）。
  - 停止：delete_network_instances([id]).await，等适配器释放
    的现有逻辑可保留为兜底。
  - 设备页：collect_network_infos_sync() 的 peer_route_pairs
    （route.hostname/ipv4/cost/path_latency + conns 延迟/隧道协议）
    正好映射现有 PeerInfo，不再需要 easytier-cli 和 rpc_portal。
  - 日志：easytier 用 tracing/log，logging+tracing-log feature
    下可装 subscriber 转发到日志页，替代 stdout 管道捕获；
    [et] 前缀和错误识别逻辑可复用。

## 必须避开的坑

- 不能用 default features：含 faketcp -> pnet_datalink 静态导入
  packet.dll，整程序在没装 Npcap 的机器上起不来（v0.5.2 的
  packet.dll 弹窗会从子进程升级为 EasyMuse 本体打不开）。
  精选 features 已避开，packet.dll 桩可随之删除。
- easytier-ffi 的依赖写死 easytier default-features=true，
  同样会带入 faketcp，所以不用 FFI crate，直接用 easytier 库。
- Windows 交叉编译（llvm-mingw）卡在 windivert-sys：其 build.rs
  无条件传 MSVC cl.exe 参数，mingw clang 不认。已做参数翻译
  shim（~/workspace/tools/.toolchain/wrappers/clang-msvc-shim.py），
  windivert.c 本体已能编译，剩余是链接探针/CRT 符号问题，
  待继续攻关或改走 MSVC 工具链（cargo-xwin）。
  windivert 在 Windows x86_64 是无条件依赖（UDP 广播捕获），
  躲不开。
- 体积：PoC 11MB（Linux，含全部精选 feature）；EasyMuse 现
  12.6MB 里约 8MB 是内嵌 core/cli 的 xz。静态链接后预计
  13-16MB，单文件，不再释放两个 exe。
- 崩溃隔离变差：core 崩溃会带崩 GUI（现在子进程崩了 GUI 还在，
  还能自动重试）。panic=abort 现配置下尤其如此；可评估改
  panic=unwind + catch_unwind 包裹实例启停。
- 升级 EasyTier = 重新编译发版（现在换内嵌二进制即可）；
  git 依赖锁 tag，Cargo.lock 入库保证可复现。
- 许可证：EasyTier LGPL-3.0，静态链接需在 README/官网保留
  第三方许可声明并提供源码获取方式（仓库已公开，满足）。

## 工作量估计

- 主程序改造：et_child 子进程管理换 InstanceManager + tokio
  runtime 常驻，约 300-400 行改动（start/stop/query_peers/
  日志转发/看门狗适配），删 ensure_easytier 释放逻辑与
  packet 桩，保留 wintun 释放。
- 构建：build-windows.sh 加 protoc + shim；CI 同步。
- 验证：Linux 本机组网实测可做；Windows 需真机验证 TUN
  建网卡、托盘、更新重启（单进程后更新替换 exe 更干净）。

## 状态

已落地 v0.6.0（2027-01-01）：Windows 交叉编译攻通，根源是
shim 误丢 -o 输出路径（/home/... 被当 MSVC flag）+ 反斜杠
子目录路径；修正后 PoC 与主程序均编译成功，exe 无
packet.dll 导入。主程序已按上改造：单进程、wintun 释放、
tracing 日志转发、panic=unwind+catch_unwind。
