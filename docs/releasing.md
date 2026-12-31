# 发布流程 / Release process

每个版本发布 GitHub Release 时，必须写中英文改进说明，不能只写版本号和下载链接。

For every GitHub Release, bilingual (Chinese + English) release notes are required. A version number and download link alone are not enough.

## 步骤 / Steps

1. 在 `docs/changelog.md` 记录本版变更。
   Record the changes in `docs/changelog.md`.
2. 新建 `docs/releases/vX.Y.Z.md`，按下面模板写中英文说明；若中间版本未单独发 Release，把其改进一并列入并注明。
   Create `docs/releases/vX.Y.Z.md` using the template below. If an intermediate version had no separate Release, include its changes and say so.
3. 提交并推送代码，确认版本号、下载文件与 `version.json` 一致。
   Commit and push; verify the version, download files, and `version.json` agree.
4. 创建或更新 GitHub Release，正文使用 `docs/releases/vX.Y.Z.md` 全文。
   Create or update the GitHub Release with the full contents of `docs/releases/vX.Y.Z.md` as the body.
5. 打开 Release 页面核对中英文说明、下载链接均正常显示。
   Open the Release page and verify both languages and the download link render correctly.

## 模板 / Template

```markdown
## 中文

EasyMuse vX.Y.Z 发布。下载：https://easymuse.cn

### 本版改进

- **改进标题**：说明改了什么、解决了什么问题。

## English

EasyMuse vX.Y.Z is released. Downloads: https://easymuse.cn

### What's new

- **Change title**: What changed and what problem it solves.
```
