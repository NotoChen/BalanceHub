---
layout: default
title: 功能与架构参考
description: 查阅 BalanceHub 的完整能力边界、技术框架、架构分层和目录结构。
page_class: document-page
---

# 功能与架构参考

本文承接 README 中不适合展开的细节，集中说明 BalanceHub 的功能边界、技术框架、架构分层和目录结构。

Agent 工作台相关条目描述当前仓库源码，操作步骤见 [Agent 工作台](agent-workbench.html)；发布安装包的能力以对应版本的更新记录为准。

## 功能清单

| 功能 | 定义 | 实现位置 | 说明 |
| --- | --- | --- | --- |
| 云端配置同步 | 通过 WebDAV、S3 兼容存储或 GitHub 仓库加密同步中转站、可移植偏好与共享 Skill、MCP、Hook。 | `crates/core/src/services/cloud_sync/`、`src/components/settings/SettingsCloudSyncSection.vue` | 按条目与文件增量同步，首次差异和冲突使用 diff 确认；[连接与恢复说明](webdav-sync.html)。 |
| 无界面后端 | 把同一套界面部署为可用浏览器访问的服务端，不依赖桌面窗口。 | `crates/server/`、`src/api/transport.ts` | 通过 `POST /rpc` 与 `GET /events` 执行与桌面相同的命令，启动时注册 Agent 与本地网关命令并按设置运行自动刷新、签到、测活与云端同步；数据目录由环境变量指定。[部署方式](server-deployment.html)。 |
| 内置本地路由网关 | 本地多协议聚合路由、429/5xx 自动故障转移、双向流式协议互转与日预算护栏。 | `crates/gateway/`、`src/components/LocalGatewayDrawer.vue`、`src/components/gateway/` | 支持 OpenAI Chat / Responses / Embeddings、Anthropic Messages（含 `count_tokens`）与 Gemini 原生协议及自动回退，提供粘性会话与泳道溢出保热、被动 Prompt-Cache TTL 观测、余额消耗优先（Drain）、单节点并发/RPM 限流、非流式转流式聚合保活、JSONL 持久化报表、一键网关临时 CLI 启动及桌面/服务端同源管控；[使用说明](local-gateway.html)。 |
| 中转站账号管理 | 把 NewAPI、Sub2API 和通用 OpenAI 兼容 API 集中到一个桌面面板中管理。 | `src/components/ProviderBoard.vue`、`src/components/ProviderCard.vue`、`src/components/ProviderEditorDrawer.vue`、`crates/core/src/services/provider_service/` | 卡片按账号或 API Key 口径显示余额：Key 卡展示该 Key 的可用额度、无限额度与同步时间，剩余额度与 OAuth 额度窗口共用 70% / 90% 告警分级；账号卡在站点报告订阅进度时，用每个窗口一条进度条（已用比例）替代钱包比例条。AnyRouter 按 NewAPI 方言兼容处理，不作为独立类型展示。 |
| OAuth 账号 | 在独立卡片查看 Codex、Claude、Gemini CLI、Grok 的套餐、额度和动态模型。 | `crates/core/src/adapters/oauth/`、`crates/core/src/services/oauth_accounts/`、`crates/core/src/api/oauth.rs`、`src/components/oauth/` | 浏览器授权、单账号续期、文件预览与互通；桌面把授权页交给系统浏览器，浏览器版在同一浏览器的新标签页打开，服务端回环不到用户浏览器时把完整回调地址粘回来即可。浏览器版导入上传文件文本、导出直接下载授权 JSON，服务端不接收客户端文件路径。OAuth 授权续期在服务端以服务端自己的设备标识执行。[支持范围与使用方式](oauth-accounts.html)。 |
| 认证方式管理 | 按协议保存账号密码、Cookie、访问令牌、Refresh Token、API Key 等认证信息。 | `src/stores/provider-types.ts`、`crates/core/src/models/`、`crates/core/src/adapters/` | NewAPI / Sub2API 默认账号密码；通用 API 只使用 API Key。 |
| 操作能力契约 | 由 Rust 统一判断账号管理、签到、密钥管理和邀请等操作是否可用。 | `crates/core/src/models/provider_domain/capabilities.rs`、`crates/core/src/contracts.rs`、`src/utils/provider-actions.ts` | 不引入类型生成工具；TypeScript 只声明 IPC 结构并读取 Rust 返回结果。 |
| 协议探测 | 并发探测 NewAPI、Sub2API，并在 API Key 模式下通过模型接口识别通用 API。 | `crates/core/src/adapters/detector.rs`、`crates/core/src/adapters/protocol/registry/` | 识别冲突或失败时允许用户手动选择协议。 |
| 站点探测 | 从中转站读取名称、图标、额度单位和货币符号。 | `crates/core/src/adapters/new_api/site.rs`、`crates/core/src/adapters/sub2_api/adapter.rs`、`crates/core/src/adapters/api.rs` | 用于减少手动填写，并保证余额、日志、签到记录单位显示一致。 |
| 余额刷新 | 查询账号或 API Key 当前额度、已用额度和可用额度。 | `crates/core/src/adapters/new_api/quota.rs`、`crates/core/src/adapters/sub2_api/`、`crates/core/src/services/provider_service/quota.rs` | API Key 查询明确按 Key 维度展示；无限额度按无限状态处理。 |
| 订阅额度窗口 | 读取订阅制账号的周期额度（NewAPI 订阅、Sub2API 日 / 周 / 月窗口），在卡片与托盘展示已用比例。 | `crates/core/src/adapters/new_api/quota/subscription.rs`、`crates/core/src/adapters/sub2_api/subscriptions.rs`、`src/utils/provider-display.ts` | 订阅窗口是该类账号真正的额度来源，钱包只作为溢出；接口不存在或读取失败时保持钱包余额，不伪造窗口。 |
| Key 级额度 | 只用 API Key 读取该 Key 自己的额度与消费限额，不需要账号登录。 | `crates/core/src/adapters/sub2_api/key_usage.rs`、`src/utils/provider-display.ts` | Sub2API 的 `GET /v1/usage` 返回 Key 总额度（已用 / 剩余 / 上限）、5 小时 / 每日 / 每周限额，或订阅分组的日 / 周 / 月限额与钱包余额；限额为 0 表示该窗口未启用。读取失败只让额度区块显示未公开，模型列表照常刷新。 |
| 自动刷新 | 按用户配置周期刷新中转站状态。 | `crates/core/src/services/scheduler.rs` | 适合多站点长期挂后台观察余额和异常状态。 |
| 签到 | 对支持签到的 NewAPI 兼容站点执行每日签到。 | `crates/core/src/adapters/new_api/check_in.rs`、`crates/core/src/adapters/new_api/check_in/standard.rs`、`crates/core/src/services/provider_service/check_in.rs` | 默认使用 NewAPI 官方的 `GET/POST /api/user/checkin`；需要 Turnstile 时转入浏览器。新版站点（如 AnyRouter）只接受访问令牌或登录 JWT，Cookie 会话被拒绝时会自动改用已保存的访问令牌重试。签到结果会结合接口返回和余额变化展示，避免把无余额变化误判为有效收益。 |
| 签到记录 | 展示每日签到结果和余额增量。 | `src/components/CheckInCalendarModal.vue`、`crates/core/src/adapters/new_api/check_in/records.rs` | 兼容站点返回的显示额度和 NewAPI 原始额度单位转换。 |
| 用量趋势 | 查看周期内请求量、额度消耗趋势和模型响应质量。 | `src/components/UsageTrendModal.vue`、`src/composables/useUsageTrendChart.ts`、`crates/core/src/adapters/new_api/usage.rs`、`crates/core/src/adapters/sub2_api/usage.rs` | 用于判断站点消耗变化、请求峰值和账户使用节奏。NewAPI 站点开启性能采样时，面板额外列出各模型近 24 小时的成功率、平均耗时与吞吐，成功率低的排在前；没有该接口或未采样的站点不显示这一块。周期选项中的「24 小时」指今天零点到现在，两种协议取同一段时间；Sub2API 返回小时桶，NewAPI 的用量接口只按天归档，图表副标题按实际返回的桶标注汇总粒度。顶栏的用量按钮不带中转站：并发读取全部 NewAPI 与 Sub2API 站点并合并请求次数、模型排行和响应质量，没有单一配额单位，读取失败的站点单独列出原因；只能读 Key 自身额度的 API Key 卡片和账户状态异常的站点不参与汇总，也不会被当成失败。 |
| 请求日志 | 查看模型请求记录、状态、Token 和消耗。 | `src/components/RequestLogsModal.vue`、`crates/core/src/adapters/new_api/logs.rs`、`crates/core/src/adapters/sub2_api/adapter.rs` | 消耗金额沿用站点元数据中的额度单位、货币符号和换算规则；两个协议都按 30 天窗口取日志，统计数字与列表使用同一段筛选（Sub2API 的 RPM / TPM 取自站点近 5 分钟指标）。 |
| API Key 管理 | 从卡片快捷入口进入“编辑中转站 → 认证凭据”，在同一页维护全部 Key、选择当前调用 Key 并查看 Agent 独立绑定；具备账号管理凭据时才同步、创建或删除站点 Key。 | `src/components/provider-editor/ProviderApiKeyVault.vue`、`crates/core/src/adapters/new_api/keys.rs`、`crates/core/src/adapters/sub2_api/keys.rs` | Key 操作即时保存，不再叠加第二个管理弹窗；纯 API Key 卡片不会提供无来源的站点刷新，被 Agent 使用的 Key 不能直接删除。 |
| 修改密码 | 在支持的账号协议上发起密码修改流程。 | `src/components/PasswordChangeModal.vue`、`crates/core/src/adapters/new_api/account.rs`、`crates/core/src/adapters/sub2_api/adapter.rs` | 仅在协议、站点能力和认证信息满足要求时展示操作入口。 |
| 可用模型 | 读取中转站可用模型清单。 | `src/components/AvailableModelsModal.vue`、`src/composables/useAvailableModels.ts` | 用于确认当前站点是否支持目标模型。 |
| CLI 测活 | 使用已注册的 Agent CLI 对中转站执行真实请求验证。 | `crates/agent/src/services/liveness.rs`、`crates/agent/src/services/agent_cli/<agent>/liveness.rs` | 32 种已接入 Agent 中除 Qoder、PenguinHarness 与 Raycast 外均支持测活，例如 Codex CLI、Claude Code、Gemini CLI、Grok Build、Pi、OmO、omp、Command Code；测活会消耗真实额度，首次开启自动测活前会要求确认。 |
| CLI 候选扫描 | 扫描本机已注册 Agent CLI 的可执行文件。 | `crates/agent/src/services/agent_cli/discovery.rs`、`src/components/agent-workspace/AgentInstallationModal.vue` | 在 Agent 卡片“版本与路径”中查看候选、按需深度扫描并采用路径；不扫描 Codex Desktop App 内置二进制。 |
| Agent 工作台 | 在主面板切换中转站和 Agent 视角，按总览、Skill、MCP、插件、Hook、运行中进入管理。 | `src/components/agent-workspace/AgentDashboard.vue`、`src/stores/agent-workspace.ts` | Agent 卡片展示原生图标、名称、版本、资源、活动会话数量，并按 BalanceHub 观测到的会话给出最近活动时间；卡片筛选复用同一全局资产列表。 |
| 全局资产与绑定 | 按逻辑资产汇总各 Agent 的原生绑定、配置来源、变体和差异。 | `crates/agent/src/services/agent_cli/catalog/`、`src/components/agent-workspace/AgentCatalogPanel.vue` | 同名不直接视为同一资产；待确认的对应关系由用户关联，保留不同配置变体。 |
| 共享定义与应用 | 新建或收录 Skill / MCP / Hook 共享定义，保存版本后选择目标并预览、确认应用。 | `crates/agent/src/api/catalog.rs`、`src/components/agent-workspace/AgentCatalogDefinitionModal.vue`、`src/components/agent-workspace/AgentCatalogPlanModal.vue` | 保存共享库与写入原生配置是独立动作；后台逐目标展示执行和验证结果。Hook 保留各 Agent 的原生变体，插件不作为跨生态安装分发包。 |
| 统一 Hook 管理 | 管理已有用户规则及所支持范围的新建、编辑、启停、恢复和移除。 | `crates/agent/src/services/agent_cli/catalog/`、`src/components/agent-workspace/AgentCatalogPanel.vue` | 来源、父插件关系和原生策略分别表达；BalanceHub 会话状态接入只是可选辅助项，不限制通用规则管理。 |
| CLI 版本与升级 | 检查本机已有安装的版本，预览后沿用原渠道和目录升级；未安装时打开官方安装说明。 | `crates/agent/src/services/agent_cli/lifecycle/`、`src/components/agent-workspace/AgentInstallationModal.vue` | 确认后进入后台任务；可用动作受来源、平台和依赖约束，改用新路径时需显式采用已验证的启动路径。 |
| Agent 自动更新 | 每个安装独立开启，后台检测原渠道版本并在空闲时升级。 | `crates/agent/src/services/agent_cli/lifecycle/automation/`、`src/components/agent-workspace/AgentAutomaticUpdateControl.vue` | 复用手动升级计划、进程占用检查和任务记录；失败暂停，设置仅保存在本机。[使用说明](agent-updates.html)。 |
| 版本与路径 | 从 Agent 卡片版本号或安装状态查看本机已有安装、启动路径、版本更新、深度扫描和就地诊断；会话 Hook 操作位于 Hook 分类。 | `src/components/agent-workspace/AgentInstallationModal.vue`、`src/composables/useAgentHookConsole.ts` | 原生生态没有开关、来源不明或条件不足时保留具体原因，不显示虚假的成功状态。 |
| 原生配置管理 | 从各 Agent 卡片的文件名直接编辑或预览已有配置，显示实际路径和加载说明；定位和系统打开位于文件编辑器中。 | `crates/agent/src/services/agent_cli/configuration/`、`src/components/agent-workspace/AgentConfigurationEditorModal.vue` | 普通配置不依赖中转站或 CLI 安装，使用完整原文编辑。关闭后在内存中保留未保存草稿，重新打开同一文件可继续；切换文件先处理当前草稿。确认计划后后台写入，冲突和部分结果按文件展示。中转站默认 CLI 配置切换复用此流程，需要创建文件时在保存预览中明确展示。 |
| 临时 CLI 启动 | 使用当前中转站或 OAuth 账号临时启动已注册的 Agent CLI。 | `crates/agent/src/services/temporary_cli/`、`crates/agent/src/services/agent_cli/<agent>/launch.rs`、`src/components/AgentRuntimeModal.vue` | 中转站覆盖 API Key、Base URL、模型和有效代理；OAuth 卡片改用账号自己的授权。工作目录由用户选择，其他 CLI 配置继续沿用默认配置。 |
| Agent 默认配置切换 | 把中转站的地址与 Key，或 OAuth 账号的授权写到对应 Agent 的原生配置文件。 | `crates/agent/src/services/agent_cli/config_support/`、`crates/agent/src/services/agent_cli/<agent>/config.rs`、`src/components/AgentConfigurationEditorModal.vue` | 预览后保存，保留文件原有排版和其他字段；切到 OAuth 账号时同时清理会抢先生效的中转字段，不保留备份。Codex 凭据存储不是 `file` 时拒绝切换并给出原因。 |
| 统一代理 | 为业务请求、Webhook、updater、测活 CLI 和临时 CLI 解析同一套代理语义。 | `crates/core/src/network/` | 支持无代理、自定义 HTTP/SOCKS 代理及系统手工 HTTP/HTTPS/SOCKS 配置；PAC/WPAD 或无法静态读取的桌面配置保留运行环境，不虚构已解析结果。 |
| 导出到其他应用 | 从卡片把中转站的接口地址和 API Key 写入 Magpie 或 CC Switch，由目标应用确认添加或替换。 | `src-tauri/src/services/provider_app_import.rs`、`crates/core/src/platform/provider_app.rs`、`src/components/provider-card/ProviderAppImportList.vue` | Magpie 使用原生导入协议，支持中文名称和缺少 Key 后补填；模型由目标应用按 Key 获取。CC Switch 保留七种 Agent 和默认模型。地址、凭据约束与可用状态统一由 Rust 决定，打开失败时支持主动复制链接。详见[应用导入](app-import.md)。 |
| 测活时间线 | 保存并展示每个中转站最近的测活结果。 | `src/components/ProviderLivenessTimeline.vue`、`src/utils/provider-liveness.ts` | 用于区分余额正常但 CLI 不可用、模型不可用或网络异常。 |
| 系统通知 | 对自动刷新、自动签到等结果发出系统通知。 | `crates/core/src/services/notifications/adapters/system.rs` | 系统通知使用纯文本内容，避免显示 Markdown 语法。 |
| Webhook 通知 | 通过钉钉、企业微信、飞书、Slack 或通用 Webhook 推送消息。 | `crates/core/src/services/notifications/adapters/` | 不同渠道按各自消息格式发送，并处理签名和返回校验。 |
| 配置导入导出 | 将本地中转站配置导出备份或迁移到另一台设备。 | `src/composables/useAppDataTransfer.ts`、`crates/core/src/storage.rs` | 导出的配置可能包含敏感认证信息，应自行妥善保管。 |
| 本地存储恢复 | 读写本地配置，并从临时文件恢复异常写入。 | `crates/core/src/storage.rs` | 避免写入中断导致配置文件损坏。 |
| 系统托盘 / 菜单栏 | 将桌面 App 保持在后台并提供快速入口。 | `src-tauri/src/tray.rs` | 支持显示窗口、刷新和退出，适合长期后台运行。 |
| 自动更新 | 从 GitHub Releases 读取更新元数据并安装新版本。 | `src/composables/useAppUpdater.ts`、`src-tauri/src/services/app_updater.rs`、`src-tauri/tauri.release.conf.json` | 启动 30 秒后静默检查，之后每 6 小时检查；只提示、不自动下载。下载可取消，并有 45 秒停滞超时、20 分钟总时限和 256 MiB 上限；`.sig` 用于签名校验。 |
| 主题和响应式布局 | 提供明暗主题和不同窗口宽度下的可用布局。 | `src/styles/modules/` | 优先保证桌面工具场景的信息密度和扫描效率。 |

## 技术框架

| 层级 | 技术 | 用途 |
| --- | --- | --- |
| 桌面容器 | Tauri 2 | 打包跨平台桌面应用，提供窗口、托盘、权限、通知、更新和系统能力。 |
| 后端语言 | Rust 2021 | 实现协议适配、调度、存储、通知、测活和 Tauri command。 |
| 前端框架 | Vue 3 | 构建设置、卡片、弹窗、抽屉和状态交互。 |
| 前端状态 | Pinia | 管理中转站、设置、运行状态和 UI 派生数据。 |
| UI 组件 | Arco Design Vue | 提供表单、弹窗、按钮、抽屉、消息提示等基础组件。 |
| 构建工具 | Vite 6 | 前端开发服务器和生产构建。 |
| 类型系统 | TypeScript | 约束前端状态、API 返回和组件数据。 |
| HTTP 客户端 | reqwest | 后端访问中转站、Webhook 和更新相关接口。 |
| HTTP 服务端 | axum | 无界面后端的 RPC、事件流与前端静态文件。 |
| 异步运行 | tokio | 支撑定时任务、网络请求和外部进程等待。 |
| 序列化 | serde / serde_json | 读写本地配置、解析协议响应、构造 Webhook 请求。 |
| 加密签名 | hmac / sha2 / base64 | 生成钉钉、飞书等 Webhook 签名。 |
| 时间处理 | chrono | 处理签到日期、调度时间和本地时间判断。 |
| Tauri 插件 | opener / dialog / notification / autostart / updater / process | 打开链接、文件选择、系统通知、开机启动、自动更新和进程能力。 |

## 架构说明

BalanceHub 按“前端交互、宿主通道、核心服务、站点接口、本地存储”分层，同一个前端可以接两种宿主：

```text
Vue 3 UI
  -> composables / Pinia store
    -> src/api/transport.ts（唯一宿主通道）
       ├─ 桌面：Tauri invoke / listen
       └── 浏览器：HTTP /rpc + WebSocket /events
          -> 宿主实现（src-tauri 或 crates/server）
            -> balancehub-core: services/provider_service 调度业务
              -> adapters/protocol 运行时分发与描述注册表
                -> adapters/new_api
                -> adapters/sub2_api
                -> adapters/api
                -> adapters/oauth
                -> adapters/cli_proxy_api
              -> services/oauth_accounts 授权任务与文件互通
              -> services/scheduler 自动刷新
              -> services/check_in_tasks 签到任务
              -> services/notifications 发送通知
              -> storage 读写本地配置
            -> balancehub-agent: agent_cli、cli_sessions、temporary_cli、资产库与测活
            -> 桌面扩展（src-tauri/services）: updater、日志、应用导入投影
```

`balancehub-core` 和 `balancehub-agent` 都不依赖 Tauri：数据目录、事件广播、系统通知和打开链接统一走 `host::Host`，桌面在 `src-tauri/src/desktop_host.rs` 实现，服务端在 `crates/server/src/host.rs` 实现。Agent 配置、终端和浏览器窗口由运行机器是否具备相应能力决定：本地分离部署或带桌面会话的服务器可以像桌面版一样使用，无显示环境下只隐藏可见窗口入口，测活与签到仍以无头模式运行。

前端负责操作体验和状态呈现；Rust 负责带认证的站点请求、调度、持久化、通知和外部 CLI 调用。凭据默认保存在本机；启用云端同步（WebDAV、S3 兼容存储或 GitHub 仓库）后，同步范围内的凭据在本机加密后上传到用户指定的服务。业务请求由后端执行，浏览器页面不直接访问中转站。

## 目录说明

```text
.
├── README.md                         # 项目入口、能力摘要、截图和文档导航
├── CHANGELOG.md                      # 用户可感知的版本更新记录
├── CONTRIBUTING.md                   # 本地开发、二次开发和仓库协作边界
├── docs/                             # GitHub Pages 文档站和详细说明
│   ├── index.html                    # 项目主页
│   ├── getting-started.md            # 快速开始
│   ├── provider-config.md            # 中转站配置说明
│   ├── local-gateway.md              # 内置本地路由网关与跨协议互转说明
│   ├── agent-workbench.md            # Agent 工作台与共享资产说明
│   ├── liveness.md                   # Agent CLI 测活说明
│   ├── release.md                    # 发布包和自动更新说明
│   ├── faq.md                        # 常见问题
│   ├── reference.md                  # 功能与架构参考
│   └── assets/screenshots/           # README 和 Pages 共用截图
├── .github/
│   ├── workflows/ci.yml              # 多平台质量检查
│   ├── workflows/release.yml         # tag 触发的正式打包发布
│   ├── workflows/pages.yml           # GitHub Pages 文档站部署
│   ├── workflows/close-pull-requests.yml
│   ├── scripts/release-notes.mjs     # 从 CHANGELOG 生成 Release 正文
│   └── ISSUE_TEMPLATE/               # Issue 模板
├── src/                              # Vue 前端
│   ├── App.vue                       # 应用根组件
│   ├── main.ts                       # 前端入口
│   ├── api/                          # Tauri invoke 封装
│   ├── components/                   # 页面、抽屉、弹窗、卡片和设置组件
│   │   ├── provider-card/            # 中转站卡片头部、主体、操作区和弹出菜单
│   │   ├── gateway/                  # 本地路由网关总览、路由策略、统计报表与实时日志面板
│   │   └── agent-workspace/          # Agent 卡片、全局资产、版本、路径与诊断入口
│   ├── composables/                  # 前端状态编排和业务动作
│   ├── stores/                       # Pinia store、类型和默认值
│   ├── styles/                       # 全局样式和业务模块样式
│   └── utils/                        # 展示格式化、拖拽、测活、趋势等工具函数
├── crates/
│   ├── core/                         # balancehub-core：协议、模型、存储、调度（不依赖 Tauri）
│   │   └── src/
│   │       ├── api/                  # 传输无关的命令分发
│   │       ├── host.rs               # 宿主接口（数据目录、事件、通知、打开链接）
│   │       ├── adapters/             # 协议探测、运行时分发与各协议实现
│   │       ├── models/               # Rust 数据模型
│   │       ├── network/              # 跨平台系统代理解析和统一网络语义
│   │       ├── services/             # 额度、签到、OAuth、调度、通知等服务
│   │       └── storage/              # 本地配置读写、版本检查和恢复
│   ├── agent/                        # balancehub-agent：Agent CLI、会话、临时 CLI、WSL（不依赖 Tauri）
│   │   └── src/
│   │       ├── api/                  # 传输无关的 Agent 命令分发
│   │       ├── host.rs               # 文件打开扩展点与桌面会话探测
│   │       ├── state.rs              # 进程级服务注册表与访问身份
│   │       └── services/             # agent_cli、agent_runtime、cli_sessions、temporary_cli、wsl、liveness
│   ├── gateway/                      # balancehub-gateway：内置本地多协议路由、跨协议互转与自动故障转移网关
│   │   └── src/
│   │       ├── api.rs                # 桌面与服务端共享的网关命令真源
│   │       ├── router.rs             # 路由组匹配、粘性会话、加权并发调度与智能推荐
│   │       ├── server.rs             # Axum 代理服务、故障转移与日预算护栏
│   │       ├── translate.rs          # OpenAI Chat ↔ Anthropic Messages 双向流式互转
│   │       └── telemetry.rs          # 冷却表、粘性表、并发追踪与 JSONL 持久化报表
│   └── server/                       # balancehub-server：无界面后端（axum，/rpc + /events）
└── src-tauri/                        # Tauri / Rust 后端
    ├── tauri.conf.json               # 开发配置、窗口、安全策略和插件配置
    ├── tauri.release.conf.json       # Release / updater 构建配置
    ├── capabilities/                 # Tauri 权限能力配置
    ├── icons/                        # 应用图标
    └── src/
        ├── lib.rs                    # Rust 库入口
        ├── desktop.rs                # Tauri 应用编排、插件和 command 注册
        ├── desktop_host.rs           # 桌面宿主实现（数据目录、事件、通知、托盘）
        ├── commands/                 # 桌面 command：Agent 桥接与桌面专属能力
        ├── main.rs                   # 桌面进程入口
        ├── state.rs                  # 桌面运行状态（核心配置状态）
        ├── tray.rs                   # 系统托盘 / 菜单栏
        └── services/                 # 桌面专属：更新器、日志、应用导入投影
```

## 关键边界

- BalanceHub 以桌面 App 为主，同时提供无界面的 `balancehub-server`；两种形态共用 `balancehub-core` 与 `balancehub-agent`。服务端同样提供 Agent 工作台、配置读写和会话检索；终端启动、可见登录窗口这类能力取决于运行机器是否有桌面会话。运行、容器与反向代理见[服务端部署](server-deployment.md)。
- 当前支持 NewAPI、Sub2API 和通用 API Key；AnyRouter 作为 NewAPI 方言兼容，不在 UI 上作为独立类型展示。
- 通用 API 只提供 API Key、模型识别和 CLI 相关能力，不虚构账号、签到或站点密钥管理能力。
- 操作能力以 Rust 为唯一真源，前端只消费后端返回的 actions，不维护同源业务判断。
- Skill / MCP / Hook 共享定义只有显式应用后才写入所选 Agent；Hook 保留各 Agent 的原生事件与规则，插件与扩展保持原生生态归属。
- Agent 资产操作和 已有 CLI 升级按平台、版本、来源与实际条件开放；界面给出的不可用原因不应被理解为所有渠道均已支持。
- 仓库只接受 Issue，不接受 Pull Request。
- 不提交本地配置、导出的中转站配置、Cookie、访问令牌、API Key、updater 私钥或真实账号数据。
