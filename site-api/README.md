# EasyMuse 下载解析 + 302 直链重定向

轻量 Web 工具：解析微软商店应用（默认 Muse from Meta，产品 ID
`9PPFK9B2FP5M`）的官方安装包直链，点击后 302 跳转微软 CDN 下载。
**后端绝不拉取、缓存或转发文件内容**，只解析元数据与直链。

## 结构

```
site-api/
  server.py            # HTTP API + 302 + 限流 + token（标准库，Python 3.6+）
  security.py          # 输入白名单（防 SSRF）/ 重定向白名单（防开放重定向）
  parsers/
    base.py            # Parser 适配器接口 parse(input) -> ParsedResult
    microsoft_store.py # 微软商店解析器（DisplayCatalog + FE3 SOAP）
    wu_ids.py          # SyncUpdates 客户端标识列表（协议数据）
  cache/lru.py         # 内存 LRU + 并发合并（预留 Redis 替换点）
  tests/test_all.py    # 单元测试
  .env.example
```

前端页面在 `../site/muse.html`，官网首页有一键下载按钮。

## 接口

- `POST /api/parse` `{input}` / `GET /api/parse?input=`：返回标题与
  文件列表（filename/size/expiresAt/sha256/kind/arch/downloadPath/directUrl）。
  input 可为产品 ID 或 `apps.microsoft.com/detail/<id>` 链接，其余拒绝。
- `GET /api/download?token=...` 或 `?file=main|dep-x64|dep-arm64|dep-x86`
  （可加 `&id=<产品ID>`）：302 到微软 CDN，带
  `Cache-Control: no-store`、`Referrer-Policy: no-referrer`，
  Location 原样不二次编码。错误：400 参数无效 / 404 无此资源 /
  429 限流 / 502 上游解析失败。
- `GET /health`

缓存：直链带过期（P1）取 `expiresAt-5分钟`（保底 60s），否则 10 分钟；
同资源并发解析合并为一次上游请求。上游超时 10s、重试 2 次。

## 本地启动

```sh
cp .env.example .env   # 改 TOKEN_SECRET
set -a; . ./.env; set +a
./run.sh               # 或 python3 server.py
curl -i 'http://127.0.0.1:18765/api/download?file=main'
python3 -m unittest discover -s tests -v
```

## 线上部署（easymuse.cn）

- 服务：`/opt/easymuse-download/`，systemd `easymuse-download`
  （127.0.0.1:18765，密钥在同目录 `.env`，600）。
- nginx：宝塔 extension `api.conf` 把 `/api/`、`/health` 反代到该端口。
- 更新：打包 `site-api/` 上传解压到该目录，`systemctl restart easymuse-download`。
