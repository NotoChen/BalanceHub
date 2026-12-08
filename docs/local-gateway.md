---
layout: default
title: 内置本地路由网关
description: 使用 BalanceHub 内置的多协议本地路由网关实现自动故障转移、双向流式协议互转、Prompt-Cache 粘性会话与日消费预算护栏。
page_class: document-page
---

# 内置本地路由网关

BalanceHub 内置基于 Rust / Axum 的轻量级本地路由网关（`balancehub-gateway`），与桌面端和无界面服务端（`balancehub-server`）共用同一套配置与控制面。

核心目标：**让 Claude Code、Codex CLI、Gemini CLI、OpenCode 等工具只需指向一个稳定的本地地址，即可自动享用所有已托管中转站的容灾切换、双向协议互转、Prompt Cache 粘性保持与实时成本监控。**

## 快速启用与接入

1. 点击顶栏「本地网关」状态药丸、按下快捷键 `Cmd/Ctrl + G`，或从系统托盘菜单选择「本地路由网关」。
2. 点击右上角「启动网关」，默认监听 `http://127.0.0.1:18765` 并自动生成随机访问密钥（`bh-gw-...`）。
3. 选择以下任一接入方式：
   - **一键启动临时 CLI（推荐）**：在网关抽屉「总览与接入」页直接点击 `Claude Code`、`Codex CLI`、`Gemini CLI` 或 `OpenCode`（或在 `Cmd/Ctrl + K` 命令面板中搜索「以本地网关启动」）。BalanceHub 会自动注入临时环境变量与 `NoProxy` 规则并拉起终端，不改写本机原生配置文件。
   - **环境变量手动接入**：复制「总览与接入」页提供的 `ANTHROPIC_BASE_URL` / `OPENAI_BASE_URL` / `GOOGLE_GEMINI_BASE_URL` 代码片段即可。

## 支持的协议端点

| 端点 | 兼容客户端 | 说明 |
| --- | --- | --- |
| `GET /health` | 探活脚本 / 监控探针 | 返回网关运行状态、版本号及无密钥运行态指标（累计请求、在途并发、冷却节点数、24h 估算消费与预算超限标志） |
| `GET /v1/models` | 全部 OpenAI / Anthropic 客户端 | 汇总全部已启用中转站可用模型、模型别名、成员覆写模型与已启用路由组虚拟入口（`group/{group_id}`） |
| `GET /v1/models/{id}` | OpenAI SDK / 探活客户端 | 查询单个模型、含斜杠供应商前缀模型（如 `anthropic/claude-*`）、虚拟路由组（`group/{id}`）或别名是否存在于网关目录或路由组规则中 |
| `POST /v1/chat/completions` | OpenCode / OpenAI SDK / 浏览器客户端 | 支持流式 SSE（自动补齐 `stream_options.include_usage` 采集用量）、CORS 预检、工具调用，以及转译为上游 Anthropic Messages |
| `POST /v1/responses` | Codex CLI | 原生透传与流式 Token 统计；支持节点显式设为「转 OpenAI」或「转 Anthropic」（解锁 Codex 直连 Claude，自动映射 `reasoning.effort`、并行工具调用与流式 SSE），当上游未实现该接口（返回 `404/405/501`）时自动回退至 `/v1/chat/completions`，零配置开箱即用 |
| `POST /v1/embeddings` | RAG / Cursor / OpenAI SDK | 透传向量生成请求、故障转移与 Token 统计 |
| `POST /v1/messages` | Claude Code / Anthropic SDK | 支持流式 SSE、思考块、工具调用（含 `tool_result` 嵌入式图片与 `tool_choice: none` / 并行工具开关），以及转译为上游 OpenAI Chat；透传节点若遇纯 OpenAI 上游未实现 `/v1/messages`（非 `model_not_found` 的 404/405/501）时自动同站降级转译 |
| `POST /v1/messages/count_tokens` | Claude Code | 优先透传原生 Anthropic 上游，跨协议或上游不支持时自动回退至确定性本地估算 |
| `GET /v1beta/models` / `GET /v1beta/models/{model}` | Gemini CLI / Google GenAI SDK | 返回 Gemini 格式模型列表与单模型元数据（含 `countTokens` 能力声明），支持 `x-goog-api-key`、`Authorization: Bearer` 与 `?key=` 鉴权 |
| `POST /v1beta/models/{model}:generateContent` / `:streamGenerateContent` | Gemini CLI / Google GenAI SDK | 支持原生 Gemini 透传；支持节点显式设为「转 OpenAI」或「转 Anthropic」（解锁 Gemini CLI 跑 OpenAI / Claude），当上游未实现（`404/405/501`）时自动双向转译为 `/v1/chat/completions`（含工具调用、思考块与流式 SSE） |
| `POST /v1beta/models/{model}:countTokens` | Gemini CLI / Google GenAI SDK | 优先透传原生 Gemini 上游，跨协议或上游不支持时自动回退至确定性本地估算 `{"totalTokens": N}` |
| `/g/{group_id}/v1/...`、`/g/{group_id}/v1beta/...` 与 `group/{group_id}/{model}` | 多项目隔离接入 | 分组专属虚拟入口（支持上述全部端点），也支持单一 Base URL 客户端在 `model` 字段传入 `group/{group_id}/{model}` 或 `group/{group_id}` 锁定指定路由组 |

## 路由策略与高级能力

- **路由组与模型匹配**：支持 `*`、`claude-*`、`*-mini`、`*codex*`、`claude-*-4-*` 等任意多通配符与精确模型名匹配；支持「智能推荐路由组」按当前站点健康度与余额一键生成 `Claude 主力池`、`OpenAI / Codex 池`、`Gemini 池` 与 `全模型性价比兜底池`，并在组内提供一键「按余额降序 / 按延迟升序」重排与常用模型别名预设填充。
- **五种调度策略**：
  - `优先级顺序`：严格按成员顺序优先，异常时顺延切换。
  - `健康度优先`：综合测活状态、延迟、余额与实时在途并发负荷择优，使新并发会话自然分散至空闲健康站。
  - `低成本优先`：依据已采集价目表（统一可比按量含缓存折扣与按次 `perRequest` 计费）优先低价健康节点。
  - `轮询分摊`：支持单节点权重（`1–100`）实现平滑加权轮询。
  - `余额消耗优先（Drain）`：借鉴 Magpie Pace-Drain（Use Before Expiry），先按「剩余窗口比例 / 距重置小时数」消耗即将过期且余量充沛的订阅/OAuth 窗口避免配额浪费，再清零星有限余额站点，无限额主力大池留作兜底。
- **单站点多 API Key 精准绑定**：同一中转站拥有多把令牌时，可在路由组成员内独立指定具体 API Key。
- **双向跨协议流式互转与思考/缓存映射**：每个节点可独立选择 `同协议透传`、`转 OpenAI` 或 `转 Anthropic`，完整转换 `system/developer` 提示词、多模态图片块（`image ↔ image_url`，兼容 Base64 Data URI、远程 URL 以及 `tool_result` 内嵌截图）、`tool_use ↔ tool_calls`、`tool_choice`（含 `auto` / `any` / `none` / 指定函数与 `disable_parallel_tool_use ↔ parallel_tool_calls`）、`thinking_delta ↔ reasoning_content`、`thinking.budget_tokens ↔ reasoning_effort` 与流式用量（OpenAI → Anthropic 响应自动扣除已缓存部分以免 Claude Code 重复计数）；Codex `/v1/responses` 转 OpenAI Chat 时自动将单轮并行 `function_call` 合并为单条 `assistant.tool_calls`、透传 `reasoning.effort` / `parallel_tool_calls` / `text.format` 结构化输出并解析数组形态 `function_call_output`；Gemini `/v1beta` 转 OpenAI Chat 时支持 `parametersJsonSchema`、同名并行工具调用 FIFO 队列配对、`toolConfig.functionCallingConfig` 映射、`responseMimeType` / `responseSchema` 结构化输出与 `thinkingConfig` 推理强度映射；当跨协议转发目标为 OpenAI 推理模型（`o1*` / `o3*` / `o4*` / `gpt-5*`，排除 `gpt-5-chat*`）时自动将 `max_tokens` 转为 `max_completion_tokens` 并剥离不兼容的 `temperature` / `top_p`；OpenAI → Anthropic 仅提升开头的 `system/developer` 提示词，中途注入的上下文提醒原地保留为对话消息以免破坏 Prompt Cache 前缀，并自动为长系统提示词与工具集注入 `cache_control: ephemeral` 缓存断点及 `prompt-caching-2024-07-31` 头；普通 API Key 向上游 Anthropic 转发时自动剔除 OAuth 专属 `oauth-*` beta 标记，Anthropic OAuth Token（`sk-ant-oat*`）则自动改走 `Authorization: Bearer` 并补齐 `oauth-2025-04-20` 头；Anthropic 故障转移时自动清洗空 `thinking` 块并剥离跨节点外部签名，避免备份节点返回 400。
- **Prompt-Cache 粘性会话与泳道溢出保热**：自动识别请求头（`x-session-id`、`session-id` 等）、`prompt_cache_key`、`metadata.user_id` 或剥离环境样板（`<system-reminder>` / `<environment_context>`）后的实质首轮指纹（覆盖 Anthropic / OpenAI Chat / Responses / Gemini 四种协议），按分组隔离粘性键以防多会话碰撞；节点故障或限流时自动解除粘性并无缝切换，但当原健康节点仅因并发/RPM 满载临时溢出到备站时保留原热粘性绑定，避免后续请求丢失已预热的 Prompt Cache。
- **语义级故障转移、能力上限无伤切换、假 200 拦截与流式聚合保活**：支持单节点最大并发（`maxConcurrency`）与 60 秒滑动窗口 RPM 上限（`maxRpm`）；除标准 `429` / `5xx` / `529` / 超时外，还能识别中转站非标准 `400/404` 语义错误（如 `"You're out of extra usage"`、`"余额不足"` 触发长冷却切换，`"无可用渠道"` / `model_not_found` 仅对该 `(节点, 模型)` 短冷却而不误伤同站其他模型，`context_length_exceeded` / `prompt is too long` / `too many tools` 触发单请求无伤切换至更大上下文/更高上限候选站而不冷却原节点）；跨冷却窗口保留 `1x → 2x → 4x` 指数退避，并自动解析 `Retry-After`（数值秒与 RFC 2822）、`anthropic-ratelimit-*-reset`、`x-ratelimit-reset-*`、Gemini `retryDelay` 及错误正文等待提示以精确冷却；流式 SSE 在提交响应头前预检首包以拦截假 `200` 错误流或空流 EOF，非流式 `200` 响应同样在提交前预检拦截 0 字节空包、Cloudflare/WAF HTML 拦截页与中转站假 `200` JSON 错误包并自动切换下一健康站，上游流静默超过 15 秒时输出 `: keepalive` 心跳保活；可选开启「非流式转上游流式聚合」（`streamForNonStream`），同时覆盖 OpenAI Chat 与 Anthropic Messages，防止长推理请求触发上游 CDN/代理 524 或读超时，且上游中途断流时仍可在响应提交前自动冷却并无缝切换至下一健康站（响应附带 `x-balancehub-stream-aggregated: 1`）。
- **可选本地 Prompt 隐私脱敏代理**：默认关闭，按需在「路由与容灾」页开启（`promptMasking`）。请求离开本机前在本地将 Prompt 文本中的高置信度 API Key（`sk-*`、`sk-ant-*`、`AIza*`、`ghp_*`、`AKIA*` 等）、PEM 私钥块与邮箱地址替换为可逆占位符 `[BH_MASK_N]`，收到上游非流式 JSON 或跨 chunk 边界的流式 SSE 响应后在本地自动无损还原（响应头附带 `x-balancehub-masked` 脱敏条目数）。
- **Magpie 零延迟轻量意图省钱分流**：每个路由组均可按需配置「轻量意图省钱模型（`lightweightModel`）」与「触发字数上限（默认 400 字）」。当请求满足「无工具调用、无多模态附件、非深度思考、单/两轮短文本」（如生成对话标题、提交说明、简单问答）且未携带 `x-balancehub-no-offload: 1` 时，网关不增加任何上游分类往返延迟，直接自动分流到省钱小模型并附带 `x-balancehub-intent-offloaded: 1` 与 `x-balancehub-offloaded-model` 响应头；实时请求流自动标记「意图分流」徽章。
- **全局与单路由组 24 小时滚动消费预算护栏与协议原生错误信封**：支持全局日消费上限与单路由组独立 24 小时预算上限（USD），超限时按策略执行 `仅告警提醒`（附带 `x-balancehub-budget-warning: 1` / `x-balancehub-group-budget-warning: 1` 响应头与节流系统通知）或 `熔断拦截`（返回 `HTTP 429` 防止 Agent 死循环烧费），并在网关总览页实时展示各组预算进度条与一键复制 `group/{group_id}` 快捷入口；所有网关自生成错误（401 鉴权 / 429 预算熔断 / 503 无节点 / 502 全链路失败）均自动按调用方协议格式输出原生错误结构（Anthropic `{"type":"error","error":{...}}`、Gemini `{"error":{"code":...,"status":...}}` 与 OpenAI 标准格式）。
- **路由健康巡检与一键优化**：路由编辑器持续对照各中转站最新启停状态、余额与测活/冷却结果，发现失效站点、零余额成员或异常节点排在健康节点之前时，提供一键「停用异常并按健康度重排」入口。

## 观测、预演与持久化报表

- **实时节点健康、负载与被动 Prompt-Cache TTL 观测**：在网关「总览与接入」页实时展示每个托管节点的在线状态、所属路由组、当前在途并发、60 秒滑动窗口 RPM、近 24 小时成功率/平均 TTFT、被动观测到的真实 Prompt-Cache 命中率与保活 TTL 下界（零额外探测消耗、不存原文）及剩余余额（运行时每 3 秒自动刷新），支持单节点一键解封冷却或直达该节点的实时请求流筛选。
- **路由链路预演与端到端实测**：既支持零副作用 Dry-Run 预演（模型框内置全部已启用站点模型与别名自动补全，查看别名解析、命中组、候选链路、权重、并发与 RPM），也支持点击「发一发实测」直接向运行中的网关发送最小探针请求（支持锁定指定路由组与 Anthropic / OpenAI Chat / Responses / Gemini 入口），即时返回真实命中节点、跨协议/回退标记、故障转移次数与模型回复摘要。
- **持久化统计报表与日志联动**：所有代理响应（含流式与失败）均附带 `x-balancehub-request-id` 关联头，可直接粘贴至日志搜索精确定位；准确区分未缓存输入、Prompt Cache 读取（含 Anthropic 叠加口径归一化、DeepSeek `prompt_cache_hit_tokens` 兼容、Gemini 2.5 `thoughtsTokenCount` 思考输出计量与省钱估算）与缓存写入成本；请求记录以 JSONL 滚动落盘至数据目录（`gateway-requests.jsonl`，重启自动恢复），支持按 `24 小时 / 7 天 / 全部` 查看缓存命中率、缓存省钱总额、粘性命中率、意图分流次数、平均/P95 延迟、时序柱状图及按模型/中转站/路由组排行（含各维度缓存命中率），点击排行项可直接跳转至「实时请求流」按该对象筛选；实时请求流支持暂停/继续实时流、按最新/最慢/最贵排序、按意图分流/粘性/跨协议筛选、展开详情「仅看此模型」与一键「去路由预演」，并支持一键导出 CSV；路由与容灾页支持「导出脱敏预设 / 导入路由预设」（不含本机端口与密钥）。
- **全应用深度联动**：
  - **主看板、命令面板与系统托盘**：卡片右上角展示「网关 / 在途并发 / 冷却倒计时」微标，悬停可见近 24h 转发与缓存命中率，点击直达该站网关日志或路由组；卡片右键菜单、站点详情与 OAuth 账号页均支持管理路由组、查看网关日志与一键解封；`Cmd/Ctrl + K` 命令面板支持一键启停网关、解除全部冷却与切换默认路由组；系统托盘悬停展示实时网关状态与冷却/在途/预算提示，托盘菜单可直接启停或一键解除全部网关冷却。
  - **智能选站推荐、跨站模型比价与站点请求日志**：在「智能选站推荐」与「跨站模型比价」面板中，支持按当前推荐/比价顺位一键「同步为网关路由组」并直接触发预演；「可用模型目录」与站点「请求日志」弹窗均可按任意模型一键跳转网关路由预演或直达该站网关日志。
  - **站点能力探测、测活明细、凭据详情、站点公告、用量趋势、本地会话对账、待处理中心与 Agent 工作台**：能力探测完成后可一步加入本地网关；测活明细与凭据详情弹窗均实时联动该站网关冷却状态，支持一键解封冷却、查看网关日志及按测活模型直达路由预演；站点公告弹窗每站分组均可直达该站网关日志；全局/单站用量趋势面板与本地会话对账弹窗均联动展示本地网关转发统计并直达报表或单站日志；待处理中心统一聚合全局/单路由组 24h 预算超限、路由健康巡检漂移与冷却节点，支持一键解封、看日志或直达优化；Agent 工作台总览栏实时透出本地网关运行态并一键直达。

- **多端云同步**：通过 WebDAV / S3 / GitHub 加密同步时，会自动同步路由组、模型别名与容灾/预算策略，同时保持各设备本机的启停状态、监听端口与网关密钥相互独立。

## 无界面服务端部署

`balancehub-server` 启动时若配置中 `gateway.enabled = true`，会自动拉起同一网关服务；在浏览器打开服务端控制台即可使用全部启停、路由编辑、预演、实时日志流与统计报表能力。
