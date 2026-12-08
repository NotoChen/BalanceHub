<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { ChevronDown, ChevronRight, Compass, Copy, Download, Filter, Pause, Play, RefreshCw, Trash2 } from "@lucide/vue";
import type { GatewayRequestRecord } from "../../stores/provider-types";
import {
  downloadGatewayCsv,
  formatGatewayTime,
  formatGatewayTokens,
  formatGatewayUsd,
  protocolLabel,
} from "./gatewayFormat";

const props = defineProps<{
  logs: GatewayRequestRecord[];
  busy: boolean;
  initialSearch?: { query: string; nonce: number } | null;
}>();

const emit = defineEmits<{
  refresh: [];
  clearLogs: [];
  copy: [text: string, label: string];
  inspectRoute: [model: string, protocol: string];
}>();

const searchText = ref("");
const filterMode = ref<"all" | "ok" | "failover" | "error" | "sticky" | "translated" | "offloaded">("all");
const sortMode = ref<"newest" | "slowest" | "costliest">("newest");
const paused = ref(false);
const frozenLogs = ref<GatewayRequestRecord[]>([]);
const expandedId = ref<string | null>(null);

const activeLogs = computed(() => (paused.value ? frozenLogs.value : props.logs));
const pendingWhilePaused = computed(() => {
  if (!paused.value) return 0;
  const frozenIds = new Set(frozenLogs.value.map((item) => item.id));
  return props.logs.filter((item) => !frozenIds.has(item.id)).length;
});

function togglePause() {
  if (paused.value) {
    paused.value = false;
    frozenLogs.value = [];
  } else {
    frozenLogs.value = props.logs.slice();
    paused.value = true;
  }
}

watch(
  () => props.initialSearch,
  (next) => {
    const query = next?.query.trim();
    if (query) {
      searchText.value = query;
      filterMode.value = "all";
    }
  },
  { immediate: true },
);

function toggleExpand(id: string) {
  expandedId.value = expandedId.value === id ? null : id;
}

function filterByModel(model: string) {
  const trimmed = model.trim();
  if (!trimmed) return;
  searchText.value = trimmed;
  filterMode.value = "all";
}

function isRecordSuccess(rec: GatewayRequestRecord): boolean {
  return rec.statusCode >= 200 && rec.statusCode < 300 && !rec.error;
}

function formatFailoverChain(rec: GatewayRequestRecord): string {
  const tail = isRecordSuccess(rec) ? (rec.providerName || "成功") : "全部失败";
  return `${rec.failoverChain.join(" → ")} → ${tail}`;
}

function buildDiagnostics(rec: GatewayRequestRecord): string {
  const lines = [
    `Request ID: ${rec.id}`,
    `Time: ${new Date(rec.timestampMs).toISOString()}`,
    `Protocol: ${rec.protocol} (stream=${rec.stream}, translated=${rec.translated}, sticky=${Boolean(rec.stickyHit)}, intentOffloaded=${Boolean(rec.intentOffloaded)})`,
    `Model: ${rec.requestedModel} -> ${rec.resolvedModel}`,
    `Route: group=${rec.groupName || "默认池"}, provider=${rec.providerName || "未命中"} (${rec.providerId || "-"})`,
    `Status: HTTP ${rec.statusCode} · TTFT=${rec.ttftMs ?? "-"}ms · Total=${rec.durationMs}ms`,
    `Tokens: in=${rec.inputTokens ?? 0}, out=${rec.outputTokens ?? 0}, cached=${rec.cachedTokens ?? 0}, estCost=${formatGatewayUsd(rec.estimatedCostUsd)}`,
  ];
  if (rec.failoverChain.length > 0) {
    const tail = isRecordSuccess(rec) ? (rec.providerName || "OK") : "FAILED";
    lines.push(`Failover Chain (${rec.failoverCount}): ${rec.failoverChain.join(" -> ")} -> ${tail}`);
  }
  if (rec.error) {
    lines.push(`Error: ${rec.error}`);
  }
  return lines.join("\n");
}

function exportLogsCsv() {
  const list = filteredLogs.value;
  if (!list.length) return;
  downloadGatewayCsv(
    "balancehub-gateway-logs.csv",
    [
      "时间",
      "请求ID",
      "协议",
      "请求模型",
      "实际模型",
      "路由组",
      "命中节点",
      "状态码",
      "TTFT(ms)",
      "总耗时(ms)",
      "故障转移次数",
      "流式",
      "跨协议",
      "粘性命中",
      "意图分流",
      "输入Tokens",
      "输出Tokens",
      "缓存Tokens",
      "估算费用USD",
      "错误信息",
    ],
    list.map((rec) => [
      new Date(rec.timestampMs).toISOString(),
      rec.id,
      rec.protocol,
      rec.requestedModel,
      rec.resolvedModel,
      rec.groupName ?? "",
      rec.providerName ?? "",
      rec.statusCode,
      rec.ttftMs ?? "",
      rec.durationMs,
      rec.failoverCount,
      rec.stream ? "1" : "0",
      rec.translated ? "1" : "0",
      rec.stickyHit ? "1" : "0",
      rec.intentOffloaded ? "1" : "0",
      rec.inputTokens ?? "",
      rec.outputTokens ?? "",
      rec.cachedTokens ?? "",
      rec.estimatedCostUsd != null ? rec.estimatedCostUsd.toFixed(6) : "",
      rec.error ?? "",
    ]),
  );
}

const filteredLogs = computed(() => {
  const q = searchText.value.trim().toLowerCase();
  const matched = activeLogs.value.filter((rec) => {
    const isOk = rec.statusCode >= 200 && rec.statusCode < 300 && !rec.error;
    if (filterMode.value === "ok" && !isOk) return false;
    if (filterMode.value === "failover" && rec.failoverCount === 0) return false;
    if (filterMode.value === "error" && isOk) return false;
    if (filterMode.value === "sticky" && !rec.stickyHit) return false;
    if (filterMode.value === "translated" && !rec.translated) return false;
    if (filterMode.value === "offloaded" && !rec.intentOffloaded) return false;
    if (!q) return true;
    return (
      rec.id.toLowerCase().includes(q) ||
      rec.resolvedModel.toLowerCase().includes(q) ||
      rec.requestedModel.toLowerCase().includes(q) ||
      (rec.providerName ?? "").toLowerCase().includes(q) ||
      (rec.groupName ?? "").toLowerCase().includes(q) ||
      (rec.error ?? "").toLowerCase().includes(q)
    );
  });
  if (sortMode.value === "slowest") {
    return [...matched].sort((a, b) => b.durationMs - a.durationMs);
  }
  if (sortMode.value === "costliest") {
    return [...matched].sort((a, b) => (b.estimatedCostUsd ?? 0) - (a.estimatedCostUsd ?? 0));
  }
  return matched;
});

const filterOptions: { key: typeof filterMode.value; label: string }[] = [
  { key: "all", label: "全部" },
  { key: "ok", label: "成功" },
  { key: "failover", label: "故障转移" },
  { key: "sticky", label: "粘性命中" },
  { key: "offloaded", label: "意图分流" },
  { key: "translated", label: "跨协议" },
  { key: "error", label: "异常" },
];
</script>

<template>
  <div class="gateway-section-stack">
    <div class="gateway-logs-controls">
      <a-input
        v-model="searchText"
        size="small"
        allow-clear
        placeholder="按模型、中转站、路由组、请求 ID 或错误信息筛选…"
      />
      <a-button
        size="mini"
        :type="paused ? 'primary' : 'text'"
        :title="paused ? '恢复实时请求流更新' : '暂停列表滚动以便排查当前记录'"
        @click="togglePause"
      >
        <template #icon>
          <Play v-if="paused" :size="12" />
          <Pause v-else :size="12" />
        </template>
        {{ paused ? (pendingWhilePaused > 0 ? `恢复 (+${pendingWhilePaused})` : "恢复实时") : "暂停" }}
      </a-button>
      <a-button size="mini" type="text" :disabled="filteredLogs.length === 0" @click="exportLogsCsv">
        <template #icon><Download :size="12" /></template>
        导出
      </a-button>
      <a-button size="mini" type="text" :disabled="busy" @click="emit('refresh')">
        <template #icon><RefreshCw :size="12" /></template>
        刷新
      </a-button>
      <a-button
        size="mini"
        type="text"
        status="danger"
        :disabled="busy || logs.length === 0"
        @click="emit('clearLogs')"
      >
        <template #icon><Trash2 :size="12" /></template>
        清空
      </a-button>
    </div>

    <div class="gateway-filter-chips">
      <button
        v-for="opt in filterOptions"
        :key="opt.key"
        type="button"
        class="gateway-filter-chip"
        :class="{ 'is-active': filterMode === opt.key }"
        @click="filterMode = opt.key"
      >
        {{ opt.label }}
      </button>
      <span class="gateway-filter-count">
        <a-select v-model="sortMode" size="mini" style="width: 88px; margin-right: 6px;">
          <a-option value="newest">最新优先</a-option>
          <a-option value="slowest">耗时最慢</a-option>
          <a-option value="costliest">费用最高</a-option>
        </a-select>
        显示 {{ filteredLogs.length }} / {{ activeLogs.length }} 条
      </span>
    </div>

    <div v-if="filteredLogs.length === 0" class="gateway-empty-logs">
      {{ logs.length === 0 ? "暂无代理请求记录。通过本地网关发送请求后，这里会实时展示路由命中、故障转移链路与耗时。" : "没有匹配当前筛选条件的记录。" }}
    </div>

    <div v-else class="gateway-log-list">
      <div
        v-for="rec in filteredLogs"
        :key="rec.id"
        class="gateway-log-row"
        :class="{
          'is-error': rec.statusCode >= 400 || Boolean(rec.error),
          'is-expanded': expandedId === rec.id,
        }"
        @click="toggleExpand(rec.id)"
      >
        <div class="gateway-log-top">
          <ChevronDown v-if="expandedId === rec.id" :size="13" class="gateway-log-chevron" />
          <ChevronRight v-else :size="13" class="gateway-log-chevron" />
          <span class="gateway-log-status" :class="rec.statusCode < 300 && !rec.error ? 'is-ok' : 'is-err'">
            {{ rec.statusCode }}
          </span>
          <span class="gateway-log-proto">{{ protocolLabel(rec.protocol) }}</span>
          <strong class="gateway-log-model">{{ rec.resolvedModel || rec.requestedModel || "(未知模型)" }}</strong>
          <span v-if="rec.stickyHit" class="gateway-log-sticky">粘性</span>
          <span v-if="rec.intentOffloaded" class="gateway-log-offload" title="轻量意图自动分流至省钱小模型">意图分流</span>
          <span v-if="rec.translated" class="gateway-log-translate">跨协议</span>
          <span v-if="rec.failoverCount > 0" class="gateway-log-failover">转移 {{ rec.failoverCount }} 次</span>
          <span class="gateway-log-time">{{ formatGatewayTime(rec.timestampMs) }}</span>
        </div>
        <div class="gateway-log-meta">
          <span>节点：{{ rec.providerName || "未命中" }}</span>
          <span v-if="rec.groupName">组：{{ rec.groupName }}</span>
          <span v-if="rec.ttftMs != null">TTFT {{ rec.ttftMs }}ms</span>
          <span>耗时 {{ rec.durationMs }}ms</span>
          <span v-if="rec.stream">流式</span>
          <span v-if="rec.inputTokens != null || rec.outputTokens != null">
            Token {{ formatGatewayTokens(rec.inputTokens) }}/{{ formatGatewayTokens(rec.outputTokens) }}
            <template v-if="rec.cachedTokens"> (缓存 {{ formatGatewayTokens(rec.cachedTokens) }})</template>
          </span>
          <span v-if="rec.estimatedCostUsd && rec.estimatedCostUsd > 0">
            {{ formatGatewayUsd(rec.estimatedCostUsd) }}<template v-if="rec.cacheSavedUsd && rec.cacheSavedUsd > 0">（省 {{ formatGatewayUsd(rec.cacheSavedUsd) }}）</template>
          </span>
        </div>
        <div v-if="rec.failoverChain.length > 0" class="gateway-log-chain">
          切换链路：{{ formatFailoverChain(rec) }}
        </div>
        <div v-if="rec.error" class="gateway-log-error">{{ rec.error }}</div>
        <div v-if="expandedId === rec.id" class="gateway-log-detail" @click.stop>
          <div class="gateway-log-detail-grid">
            <div><span>请求 ID</span><code>{{ rec.id }}</code></div>
            <div><span>原始 → 实际模型</span><code>{{ rec.requestedModel || "—" }} → {{ rec.resolvedModel || "—" }}</code></div>
            <div><span>命中节点 ID</span><code>{{ rec.providerId || "—" }}</code></div>
            <div><span>路由组</span><strong>{{ rec.groupName || "全局默认池" }}</strong></div>
            <div><span>响应模式</span><strong>{{ rec.stream ? "SSE 流式" : "非流式 JSON" }}{{ rec.translated ? " · 跨协议互转" : "" }}</strong></div>
            <div><span>粘性会话</span><strong>{{ rec.stickyHit ? "命中缓存亲和" : "首次/未命中" }}{{ rec.intentOffloaded ? " · 已触发轻量意图省钱分流" : "" }}</strong></div>
          </div>
          <div class="gateway-log-detail-actions">
            <a-button
              v-if="rec.requestedModel || rec.resolvedModel"
              size="mini"
              type="outline"
              @click="filterByModel(rec.requestedModel || rec.resolvedModel)"
            >
              <template #icon><Filter :size="11" /></template>
              仅看此模型
            </a-button>
            <a-button
              v-if="rec.requestedModel || rec.resolvedModel"
              size="mini"
              type="outline"
              @click="emit('inspectRoute', rec.requestedModel || rec.resolvedModel, rec.protocol)"
            >
              <template #icon><Compass :size="11" /></template>
              去路由预演
            </a-button>
            <a-button size="mini" type="outline" @click="emit('copy', buildDiagnostics(rec), '请求诊断信息')">
              <template #icon><Copy :size="11" /></template>
              复制诊断摘要
            </a-button>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.gateway-section-stack {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.gateway-logs-controls {
  display: flex;
  align-items: center;
  gap: 6px;
}

.gateway-filter-chips {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
}

.gateway-filter-chip {
  padding: 3px 9px;
  border-radius: 999px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  color: var(--text-secondary);
  font-size: 11px;
  cursor: pointer;
}

.gateway-filter-chip.is-active {
  border-color: var(--accent-primary, #3b82f6);
  background: rgba(59, 130, 246, 0.12);
  color: var(--accent-primary, #3b82f6);
  font-weight: 600;
}

.gateway-filter-count {
  margin-left: auto;
  font-size: 11px;
  color: var(--text-tertiary);
}

.gateway-empty-logs {
  padding: 28px 16px;
  text-align: center;
  font-size: 12.5px;
  color: var(--text-tertiary);
  border: 1px dashed var(--border-subtle);
  border-radius: 10px;
}

.gateway-log-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.gateway-log-row {
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-surface);
  display: flex;
  flex-direction: column;
  gap: 5px;
  cursor: pointer;
  transition: border-color 0.14s ease;
}

.gateway-log-row:hover {
  border-color: var(--border-strong);
}

.gateway-log-row.is-expanded {
  border-color: var(--accent-primary, #3b82f6);
}

.gateway-log-chevron {
  color: var(--text-tertiary);
  flex-shrink: 0;
}

.gateway-log-detail {
  margin-top: 6px;
  padding-top: 8px;
  border-top: 1px dashed var(--border-subtle);
  display: flex;
  flex-direction: column;
  gap: 8px;
  cursor: default;
}

.gateway-log-detail-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 6px 12px;
  font-size: 11.5px;
}

.gateway-log-detail-grid div {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.gateway-log-detail-grid span {
  font-size: 10.5px;
  color: var(--text-tertiary);
}

.gateway-log-detail-grid code {
  font-size: 11px;
  color: var(--text-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-log-detail-actions {
  display: flex;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 6px;
}

.gateway-log-row.is-error {
  border-color: rgba(239, 68, 68, 0.35);
}

.gateway-log-top {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  flex-wrap: wrap;
}

.gateway-log-status {
  padding: 1px 6px;
  border-radius: 5px;
  font-size: 11px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.gateway-log-status.is-ok {
  background: rgba(16, 185, 129, 0.14);
  color: #10b981;
}

.gateway-log-status.is-err {
  background: rgba(239, 68, 68, 0.14);
  color: #ef4444;
}

.gateway-log-proto {
  padding: 1px 6px;
  border-radius: 5px;
  background: var(--bg-subtle);
  font-size: 10.5px;
  color: var(--text-secondary);
}

.gateway-log-model {
  flex: 1;
  min-width: 80px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-log-sticky {
  padding: 1px 6px;
  border-radius: 5px;
  background: rgba(16, 185, 129, 0.14);
  color: #059669;
  font-size: 10.5px;
  font-weight: 600;
}

.gateway-log-offload {
  padding: 1px 6px;
  border-radius: 5px;
  background: rgba(14, 165, 233, 0.14);
  color: #0284c7;
  font-size: 10.5px;
  font-weight: 600;
}

.gateway-log-translate {
  padding: 1px 6px;
  border-radius: 5px;
  background: rgba(139, 92, 246, 0.14);
  color: #8b5cf6;
  font-size: 10.5px;
  font-weight: 600;
}

.gateway-log-failover {
  padding: 1px 6px;
  border-radius: 5px;
  background: rgba(245, 158, 11, 0.15);
  color: #d97706;
  font-size: 10.5px;
  font-weight: 600;
}

.gateway-log-time {
  font-size: 11px;
  color: var(--text-tertiary);
  font-variant-numeric: tabular-nums;
}

.gateway-log-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  font-size: 11.5px;
  color: var(--text-tertiary);
}

.gateway-log-chain {
  font-size: 11.5px;
  color: #d97706;
}

.gateway-log-error {
  font-size: 11.5px;
  color: #ef4444;
}
</style>
