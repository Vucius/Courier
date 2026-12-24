# Courier 方向调研、现状审计与改进方案

> 审计日期：2026-12-25  
> 状态：待研判（未改动业务代码，已完成 `target/` 停止追踪的仓库止血清理）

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

## 4. 分阶段改进方案

### P0：仓库卫生与高风险止血（高 ROI、低成本）
- [x] 执行 `git rm -r --cached target` 停止追踪构建产物（保留本地 `target/` 缓存）。
- [ ] （待确认）如希望同步把 `.git` 历史从 125.33 MB 瘦身，再决定是否使用 `git-filter-repo` 重写历史并 force-push。
- [ ] **用 `ammonia` 替换 `courier-security` 的手写 HTML 清洗逻辑**：
  - 保留远程图片拦截（`data-courier-remote-image="blocked"` 改写可基于 `ammonia::Builder::attribute_filter` 实现）、日志脱敏与附件风险分级；
  - 显式放行 `table` / `thead` / `tbody` / `tfoot` / `tr` / `td` / `th` 及 `colspan`、`rowspan`，修复当前 `courier-render` 读取不到跨行跨列的 Bug。
- [ ] **用 `mail-parser` 替换 `courier-mime` 内部解析实现**（保持现有对外类型边界不变，降低对上游 crate 的改动）。
- [ ] **统一 TLS 栈**：优先将 IMAP 侧也切换至 `rustls`（如配合 `tokio-rustls` / `async-imap`），或根据目标用户企业证书需求统一到 `native-tls`。

### P1：搜索与协议能力补齐
- [ ] **CJK 搜索升级**：
  - 快速方案：将 `message_search_fts` 迁至 `tokenize='trigram'`，并在 `courier-search` 中对 `< 3` 字符查询做 `LIKE` 降级（并补写数据库迁移与重建索引脚本）；
  - 进阶方案：评估嵌入 **`lindera-sqlite`**，保留单文件 SQLite 架构的同时获得真正的中/日/韩分词质量。
- [ ] **优先打磨 Generic IMAP + JMAP 双核心**：
  - 完善 IMAP 增量同步（UIDVALIDITY / HIGHESTMODSEQ / EXPUNGE / IDLE）与 `BODYSTRUCTURE` 按需拉取附件；
  - 补全 `JmapRemote` 的 `queryChanges`、发信与写回语义（配合 Fastmail、Stalwart 等现代服务器，体验远优于 IMAP）。
- [ ] **OAuth2 务实策略**：
  - 在设置 UI 与文档中明确支持 **BYOC（用户自填 `client_id` / 环境变量）** + loopback PKCE + 系统钥匙串安全存储；
  - 仅在有明确商业化/预算规划时再推进 Google CASA 审计与官方 OAuth 上架。

### P2：阅读器双模体验与差异化能力
- [ ] **阅读器双模切换**：
  - 默认保持当前的 **纯原生安全 Reader 模式**（无 JS、无追踪像素、极快、风格统一）；
  - 针对复杂账单/Newsletter，提供一键切换到**严格沙箱/CSP + 默认断网的 WebView 原样视图**（可选 feature，避免强制拉重依赖）。
- [ ] **探索 AI-native / MCP 差异化**：
  - 依托 Courier 极佳的 Local-first SQLite + `op_queue` 边界，提供一个**受权限控制的本地 CLI / MCP Server**（类似 `himalaya mcp`）：支持只读检索、摘要草拟、写入本地草稿箱，而**所有发信与破坏性操作必须经由 UI 人工确认**，兼顾安全与 2026 年的 Agent 工作流需求。

### P3：交付与质量工程
- [ ] 用 Dovecot / 真实邮件畸形语料建立 `courier-mime` + `courier-security` 回归测试集（覆盖嵌套转发、GBK/ISO-2022-JP/UTF-8 编码、XSS 载荷、内联 CID 图片）。
- [ ] 完善 CI：补充 `cargo clippy`、`cargo test`、跨平台构建验证，以及按需跟进 `iced 0.14`。

---

## 5. 待研判决策项

1. **历史瘦身**：是否需要用 `git-filter-repo` 彻底清除历史中的 `target/` 提交并 force-push（若只有个人开发且无外部 Fork，收益大且风险低）？
2. **HTML 渲染策略**：坚持 100% 纯 Iced `RenderTree`，还是接受可选 feature 的沙箱 WebView 原样模式？
3. **CJK 搜索选型**：先上零依赖的 FTS5 `trigram` + 2 字词降级，还是直接引入 `lindera-sqlite`？
4. **产品主战场**：定位「极客/隐私友好型 Generic IMAP + JMAP + 本地 MCP 邮件客户端」（BYOC OAuth2），还是投入合规成本做大众向 Gmail/Outlook 官方上架？
