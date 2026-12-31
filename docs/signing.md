# 代码签名 / Code signing（SignPath Foundation 免费开源签名）

核查日期：2027-01-01。官方条件：https://signpath.org/terms.html

## 结论

**可以申请，方向可行，但现在直接申请大概率被拒，需先补齐下面差距。**
SignPath Foundation 为开源项目免费签名（证书签发给 SignPath Foundation，
发布者显示为 SignPath Foundation），但明确要求项目有可核实的声誉，
新项目、下载量低会被拒，且无申诉机制。

## 已满足

- 公开源码仓库 + OSI 许可证：github.com/xuntee/EasyMuse，MIT。
- 已发布待签形态：GitHub Release v0.5.1 + easymuse.cn 下载页有功能说明。
- 维护者即仓库所有者，签自己的项目。
- 主页/README 已加 Code signing policy 章节与隐私声明（2027-01-01）。

## 差距 / 申请前要补

1. **可核实构建**：目前二进制在本地交叉编译，SignPath 要求构建可验证
   （GitHub Actions 自动化构建，含内嵌 EasyTier 上游二进制的来源与哈希固定）。
   需加 `.github/workflows/release.yml`：拉官方 EasyTier v2.7.2 release、
   校验固定 SHA256、pack-assets、cargo build、上传 artifact。
2. **上游二进制**：exe 内嵌未签名的 easytier-core/cli（LGPL-3.0）与
   wintun.dll（GPL-2.0）。政策允许签名包内含未签名上游 OSS 二进制，
   但单文件内嵌形态需在申请时说明；同时仓库应补第三方许可声明
   （THIRD_PARTY_NOTICES）注明版本、来源、哈希、许可证。
3. **MFA**：维护者 GitHub 与 SignPath 账号都必须开多因素认证（待用户确认）。
4. **角色分工**：Authors/Reviewers/Approvers 需明确（现为单人 xuntee，
   README 已写明；单人项目可能被要求至少形式上区分批准环节，
   每次发布手动批准签名）。
5. **声誉**：项目刚开源、无下载量/用户基数证明。建议先正常发布几个版本、
   积累 GitHub stars/下载与外部使用记录后再申请，提高通过率。
6. **元数据**：exe 版本资源已有 ProductName=EasyMuse、版本一致，
   满足 artifact configuration 的 metadata 要求（申请后在 SignPath 控制台配置）。

## 获批后流程

1. signpath.org 申请 Foundation 免费计划，填仓库、许可证、项目说明。
2. 安装 SignPath GitHub App，在 SignPath 控制台建项目、GitHub 可信构建、
   artifact 配置、签名策略（绑 Foundation 证书）。
3. GitHub 仓库 Secrets 加 SIGNPATH_API_TOKEN 等，release workflow
   用 signpath/github-action-submit-signing-request 提交签名，
   每次发布手动批准。
4. README/官网 Code signing policy 更新为：
   “Free code signing provided by SignPath.io, certificate by SignPath Foundation”。

## 注意

- 签名解决 SmartScreen 未知发布者，不解决云端打洞连通性。
- 申请需维护者本人注册 SignPath 账号并开 MFA，无法代办。
