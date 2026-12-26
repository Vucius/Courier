# Courier 方向调研、现状审计与改进方案

> 审计日期：2026-12-25  
> 状态：方向已定稿（4 项核心决策已拍板收敛；未改动业务代码，已完成 `target/` 停止追踪的仓库止血清理）

---

## 1. 结论摘要

1. **架构底子非常扎实**：`edition = "2024"`、`iced 0.13`、13 个职责清晰的 workspace crates（`proto / domain / storage / mime / render / security / credential / provider / adapter / sync / search / app / ui`）、坚持 Local-first（先写 SQLite + `op_queue` 再异步写回）与默认拦截远程图片，是非常健康的工程起点。
2. **主要问题在于“重复造了高危/高成本轮子”以及未对齐 2025–2026 邮件生态现实**：
   - 手写字符串版 HTML 清洗器（存在 XSS 绕过风险，且误过滤了 `colspan` / `rowspan`）；
   - 手写 RFC822/MIME 解析器（仅依赖 `encoding_rs`，边界与畸形邮件维护成本极高）；
   - IMAP（`async-native-tls`）与 SMTP（`rustls`）混用双 TLS 栈；
   - SQLite FTS5 默认 `unicode61` 分词器对中文/日文搜索几乎失效；
   - Gmail / Outlook 公开 OAuth2 的合规成本（CASA Tier 2 / AL1、Basic Auth 停用）需要提前定好产品策略。
3. **仓库卫生问题**：历史中误追踪了 **1,794 个 `target/` 构建产物文件**，使 `.git` 膨胀至 **125.33 MB**；本次已执行 `git rm -r --cached target` 停止后续追踪（如需连同历史体积一并瘦身，需另行确认是否重写历史并 force-push）。

---

## 2. 行业综合调研（2025–2026）

### 2.1 Rust 邮件生态成熟组件
- **协议层**：
  - **`async-imap`**：成熟的 Tokio 异步 IMAP 客户端（当前已用）。
  - **`imap-next`（`imap-codec` / `imap-types`）**：现代 **sans-I/O** 协议状态机方案，被 Pimalaya 等生态采用，可彻底解耦网络/TLS/运行时。
  - **`jmap-client`**：现代 JSON/HTTP 邮件协议（Fastmail、Stalwart Mail Server 等支持），天然更契合同步、推送与低往返延迟。
- **解析与安全层**：
  - **`mail-parser`**（Stalwart Labs）：Rust 事实标准的 RFC 5322 / MIME 解析库，经过大规模语料与 fuzzing 验证，支持多种历史字符集、嵌套 `message/rfc822` 与畸形邮件容错。
  - **`ammonia`**：基于 Mozilla `html5ever` 的白名单 HTML 清洗库，是防范 XSS 与畸形标签混淆的标准方案。
  - **`rustls`**：纯 Rust 内存安全 TLS 栈，跨平台编译与行为一致性优于混用 `native-tls`。
- **AI / Agent 化趋势**：
  - **Pimalaya / `himalaya`** 已验证模块化 sans-I/O 邮件引擎路线，并新增了 **`himalaya mcp`** 等面向 AI Agent 的本地接口——对于像 Courier 这样自带本地 SQLite 索引与队列的 Local-first 客户端，是非常自然的差异化延伸方向。

### 2.2 OAuth2 与现代邮件平台现实约束
- **Microsoft / Outlook**：已永久停用个人及企业邮箱的 IMAP/SMTP Basic Auth（明文密码），强制要求 Modern Auth（OAuth2）。
- **Google / Gmail**：`https://mail.google.com/`、`gmail.readonly`、`gmail.modify`、`gmail.compose` 均属 **restricted scopes**；公开发布且经由开发者服务端访问这些数据的应用，每年需通过 **CASA Tier 2 / AL1** 安全评估（通常约 700–1,500+ 美元/年与数周整改），未验证应用受 100 名测试用户上限及阻断警告页限制。
- **开源桌面端困境**：无法在公开源码中内置保密的 `client_secret`；若完全端侧直连（loopback + PKCE、无开发者代理服务器），仍需认真规划验证或豁免路径，实践中普遍需要支持 **BYOC（用户自备 OAuth 凭证）** 作为兜底。

### 2.3 CJK 全文搜索方案对比

| 方案 | 依赖与体积 | 中文/日文效果 | 架构侵入性 | 适用场景 |
| --- | --- | --- | --- | --- |
| SQLite FTS5 默认 `unicode61`（现状） | 零 | **差**（无分词，连贯中文查不到） | 无 | 仅英文/空格分词语言 |
| **SQLite FTS5 `trigram`** | 零（SQLite 内置） | 中等（3 字及以上极佳；**2 字词盲区**需降级 `LIKE`） | 极低 | 追求零依赖单文件部署 |
| **SQLite FTS5 + `lindera-sqlite`** | 中（需编译/加载扩展与词典） | **好**（纯 Rust 形态学分词，支持中/日/韩） | 低–中 | 保留单文件 SQLite 且要求准确 CJK 搜索 |
| **Tantivy**（纯 Rust） | 中–大（独立索引目录） | **好**（可配 Lindera/Jieba，强 BM25/分面） | 中–高 | 大邮件量、高级查询语法、多账户复杂打分 |

---

## 3. 项目当前代码审计（重点问题）

1. **手写 HTML 清洗器的安全隐患与属性误删 Bug**：
   - `crates/courier-security/src/lib.rs` 通过 `.find("<script")`、`.find("<!--")`、`.find('>')` 做字符串切片清洗，面对畸形标签、`<scr<script>ipt>`、`<svg>`、`data:` / `vbscript:`、属性值包含 `>` 等场景极易被绕过。
   - **已实测发现的功能 Bug**：`is_allowed_attr` 只放行 `href / src / alt / title / width / height / class / id / hidden / aria-hidden / data-courier-remote-image`，**把 `colspan` 和 `rowspan` 过滤掉了**；但下游 `crates/courier-render/src/lib.rs` 中的 `table_span()` 还在读取 `colspan` / `rowspan`（清洗后永远退回 `1`）。
2. **手写 MIME 解析器维护成本高**：
   - `crates/courier-mime/Cargo.toml` 仅依赖 `encoding_rs` 自研 RFC822/MIME 解析器；面对嵌套 `message/rfc822`、RFC 2231 参数、异常编码与畸形 boundary，长期踩坑成本远高于直接接入 `mail-parser`。
3. **双 TLS 栈混用**：
   - 根 `Cargo.toml` 中 `async-imap` 启用了 `async-native-tls`，而 `lettre`（SMTP）启用了 `tokio1-rustls-tls`。这会在跨平台构建、企业根证书信任与代理/排障时带来不一致。
4. **中文/日文搜索盲区**：
   - `migrations/002_search.sql` 创建 `message_search_fts` 使用默认 `unicode61` 分词器，对 CJK 邮件正文检索体验极差。
5. **纯 Iced 原生 `RenderTree` 的 HTML 排版天花板**：
   - 纯原生安全渲染（无 WebView）带来了极佳的隐私安全与轻快体验，但现实中大量账单、Newsletter 和通知邮件高度依赖嵌套表格与内联 CSS，仅靠 `RenderTree` 映射 Iced Widget 难以覆盖全部日常邮件保真需求。
6. **OAuth2 客户端凭证占位与策略未明确**：
   - `crates/courier-provider/src/oauth_providers.rs` 硬编码了 Outlook `client_id`（`81f526cb-b874-4663-a95a-41d5f48bb950`），Gmail 为占位符 `configure-client-id`。在正式对外分发前需明确走官方验证还是 BYOC 模式。
7. **Git 仓库追踪构建产物**：
   - 历史上追踪了 1,794 个 `target/` 下的文件（包括 `target/.rustc_info.json` 在 `f509995` 中仍被改动并推送），使 `.git` 达到 **125.33 MB**。
8. **GUI 框架选型评估**：
   - 现有 `iced 0.13` 架构清晰且已跑通主路径，**短期不建议为追求 GPUI 而推倒重写**；后续按需评估升级至 `iced 0.14` 即可。

---

## 4. 分阶段改进方案（按项目初心收敛后）

### P0：仓库卫生与高风险止血（高 ROI、低成本）
- [x] 执行 `git rm -r --cached target` 停止追踪构建产物（保留本地 `target/` 缓存；默认维持现有 Git 历史不强制重写，避免历史改写风险，若后续确需体积瘦身再专项执行）。
- [x] **用 `ammonia` 替换 `courier-security` 的手写 HTML 清洗逻辑**：
  - 保留远程图片拦截（`data-courier-remote-image="blocked"` 改写可基于 `ammonia::Builder::attribute_filter` 实现）、日志脱敏与附件风险分级；
  - 显式放行 `table` / `thead` / `tbody` / `tfoot` / `tr` / `td` / `th` 及 `colspan`、`rowspan`，修复当前 `courier-render` 读取不到跨行跨列的 Bug。
- [x] **用 `mail-parser` 替换 `courier-mime` 内部解析实现**（保持现有对外类型边界不变，降低对上游 crate 的改动）。
- [x] **统一 TLS 栈**：消除 IMAP（`async-native-tls`）与 SMTP（`rustls`）双栈混用，优先将 IMAP 侧也切换至 `rustls`（搭配 `rustls-native-certs` + `webpki-roots` 兼容系统/企业根证书与公共 CA）。

### P1：搜索与主流邮箱协议闭环
- [x] **CJK 搜索升级（零依赖方案）**：
  - 直接采用 SQLite 内置 FTS5 `tokenize='trigram'`，并在 `courier-search` / `courier-storage` 中对 `< 3` 字符查询做 `LIKE` 降级（已补写数据库迁移、自动检测旧表重建索引逻辑与单元测试）；
  - 不引入 `lindera-sqlite` 或 `Tantivy` 等重型分词/索引依赖，坚守单二进制轻量与单 SQLite 存储边界。
- [x] **按桌面客户端真实使用优先级打磨协议适配器**：
  1. **Generic IMAP/SMTP（第一优先级，已完成 M1 核心闭环）**：已完成 `courier-adapter` 的 `tls.rs`/`imap.rs` 拆分、真实 `INTERNALDATE`/`Date` 时间戳与 RFC 5322 `References`/`In-Reply-To` 会话归并、窗口化分批首次同步与 `BODY.PEEK[]`、`UID SEARCH`+`FLAGS` 双向已读/远程 `EXPUNGE` 对账、`BODYSTRUCTURE` 按需附件拉取、`IMAP IDLE` 后台监听及 `courier-app` 异步非阻塞同步解耦；
  2. **Gmail / Outlook（第二优先级，已完成 M2 务实打通）**：不做高成本商业合规上架审计（如 Google CASA），已在协议层与账号设置 UI 中支持 **Gmail 应用专用密码（App Password）+ BYOC（用户自填 `client_id` 持久化 / 环境变量）**、Google 离线授权参数（`access_type=offline&prompt=consent`）、密码框掩码与鉴权错误引导；
  3. **JMAP（第三优先级，已完成 M4 模块化与增量语义）**：已将 JMAP 独立拆分至 `crates/courier-adapter/src/jmap.rs`，补齐 `SyncCursor.sync_state` 持久化（含旧库兼容列迁移）、`Email/queryChanges` + `Email/changes` 增量同步（含 `cannotCalculateChanges` 回退）、真实 `receivedAt` 时间戳解析、RFC 8621 `keywords/$seen` JSON 指针补丁、`Email/import` 正确返回值解析与连通性检测。

### P2：纯原生阅读器深化（坚守「去浏览器化」初心）
- [x] **深耕 100% 纯 `iced` `RenderTree` 原生渲染**：
  - 已完善表格表头与跨行跨列渲染、可展开/收起折叠引用、可点击外链防钓鱼二次确认弹窗、单封放行远程图片与 SQLite 持久化信任发件人控制，以及接入真实账号后自动隐藏 `local-demo` 演示账号；
  - **明确不内嵌 WebView**，规避跨平台子窗口焦点/滚动/DPI 兼容泥潭、Linux `webkit2gtk` 依赖膨胀以及浏览器引擎/CSS 侧信道安全攻击面。
- [x] **长尾复杂邮件外部逃生口**：
  - 已在阅读器工具栏提供「Safe HTML」按钮，基于 `ammonia` 清洗 + 严格离线 `Content-Security-Policy`（`default-src 'none'`）生成本地预览文档并在系统默认浏览器中打开。

### P3：交付、质量工程与远期扩展
- [x] 建立真实邮件与畸形/对抗语料回归测试集（`courier-mime/tests/malformed_corpus.rs`、`courier-security/tests/xss_corpus.rs`、`courier-render/tests/render_corpus.rs`），覆盖 GBK/Shift_JIS/ISO-2022-JP/UTF-16LE/Windows-1252、RFC 2047/2231、嵌套转发、断尾 boundary、XSS/跟踪像素/路径遍历载荷与复杂表格/折叠引用渲染。
- [x] 完善 CI 与发布元数据：在 `.github/workflows/ci.yml` 增加 `macos-latest` 构建与制品上传，替换 `packaging/courier.app.toml` 全零 Windows `upgrade_code` 占位符，并在 `packaging/verify-release-smoke.ps1` 增加回归校验（`iced 0.14` 升级按需单开分支评估）。
- [ ] **（远期延后/冻结）本地 CLI / MCP 接口**：待桌面端收发、同步、阅读核心闭环彻底打磨稳定后再作为可选周边评估，现阶段不占用主线开发精力。

---

## 5. 已拍板决策结论（2026-12-25）

围绕 Courier「纯 Rust 原生、轻快安全、Local-first 的 Mailspring 风格实用桌面邮件客户端」核心定位，4 项关键决策拍板如下：

1. **Git 历史瘦身**：维持当前「已停止追踪 `target/`」状态即可，默认不重写历史/不 force-push（若后续作为纯个人无外部协作者分支需清理历史体积，再单独确认执行）。
2. **HTML 渲染策略**：**坚持 100% 纯 `iced` `RenderTree` 原生安全渲染，不内嵌 WebView**；长尾复杂排版邮件仅通过「外部系统浏览器打开离线清洗版 HTML」作为逃生口。
3. **CJK 搜索选型**：**采用零新增依赖的 SQLite FTS5 `trigram` + 短词（1~2 字）`LIKE` 降级**，不引入 `lindera-sqlite` / `Tantivy`，避免词典体积膨胀。
4. **产品主战场**：聚焦**轻量、隐私安全的纯原生桌面邮件客户端**——按「Generic IMAP/SMTP 第一 → Gmail / Outlook（BYOC OAuth2 / 应用专用密码）第二 → JMAP 第三」推进协议闭环；本地 CLI / MCP 延后至桌面核心体验完全稳定之后再议。
