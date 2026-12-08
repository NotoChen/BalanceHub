<script setup lang="ts">
import { computed, ref } from "vue";
import { Download, RefreshCw } from "@lucide/vue";
import type {
  GatewayAnalytics,
  GatewayAnalyticsBucket,
} from "../../stores/provider-types";
import {
  downloadGatewayCsv,
  formatBucketLabel,
  formatGatewayTokens,
  formatGatewayUsd,
  formatPercent,
} from "./gatewayFormat";

const props = defineProps<{
  analytics: GatewayAnalytics | null;
  windowHours: number | null;
  loading: boolean;
}>();

const emit = defineEmits<{
  changeWindow: [hours: number | null];
  refresh: [];
  inspectLogs: [query: string];
}>();

const dimension = ref<"model" | "provider" | "group">("model");

const windowOptions: { label: string; value: number | null }[] = [
  { label: "近 24 小时", value: 24 },
  { label: "近 7 天", value: 168 },
  { label: "全部记录", value: null },
];

const stickyRate = computed(() => {
  const total = props.analytics?.totalRequests ?? 0;
  if (!total) return "0%";
  return formatPercent((props.analytics?.stickyHitRequests ?? 0) / total);
});

const activeBuckets = computed<GatewayAnalyticsBucket[]>(() => {
  if (!props.analytics) return [];
  if (dimension.value === "provider") return props.analytics.byProvider;
  if (dimension.value === "group") return props.analytics.byGroup;
  return props.analytics.byModel;
});

const maxBucketWeight = computed(() => {
  const list = activeBuckets.value;
  if (!list.length) return 1;
  const maxCost = Math.max(...list.map((b) => b.costUsd), 0);
  if (maxCost > 0) return maxCost;
  return Math.max(...list.map((b) => b.requests), 1);
});

const useCostWeight = computed(() =>
  activeBuckets.value.some((b) => b.costUsd > 0),
);

function bucketPercent(bucket: GatewayAnalyticsBucket): number {
  const value = useCostWeight.value ? bucket.costUsd : bucket.requests;
  return Math.max(4, Math.round((value / maxBucketWeight.value) * 100));
}

function bucketCacheHitText(bucket: GatewayAnalyticsBucket): string {
  // 后端 `inputTokens` 已跨协议统一包含缓存读取与写入，不再与 `cachedTokens` 相加避免分母翻倍。
  const denom = Math.max(bucket.inputTokens, bucket.cachedTokens);
  if (!denom || bucket.cachedTokens <= 0) return "";
  return formatPercent(Math.min(1, bucket.cachedTokens / denom));
}

function canInspectBucket(bucket: GatewayAnalyticsBucket): boolean {
  return (
    Boolean(bucket.label.trim()) &&
    bucket.key !== "__unmatched__" &&
    bucket.key !== "__default_pool__"
  );
}

function handleInspectBucket(bucket: GatewayAnalyticsBucket) {
  if (!canInspectBucket(bucket)) return;
  emit("inspectLogs", bucket.label);
}

const maxSeriesRequests = computed(() => {
  const series = props.analytics?.hourlySeries ?? [];
  return Math.max(...series.map((p) => p.requests), 1);
});

function exportAnalyticsCsv() {
  const buckets = activeBuckets.value;
  if (!buckets.length) return;
  const dimLabel = dimension.value === "provider" ? "中转站" : dimension.value === "group" ? "路由组" : "模型";
  downloadGatewayCsv(
    `balancehub-gateway-analytics-${dimension.value}.csv`,
    [dimLabel, "请求数", "成功数", "故障转移", "输入Tokens", "输出Tokens", "缓存Tokens", "估算费用USD", "平均耗时ms"],
    buckets.map((b) => [
      b.label,
      b.requests,
      b.successRequests,
      b.failoverRequests,
      b.inputTokens,
      b.outputTokens,
      b.cachedTokens,
      b.costUsd.toFixed(6),
      b.avgLatencyMs,
    ]),
  );
}
</script>

<template>
  <div class="gateway-section-stack">
    <div class="gateway-analytics-toolbar">
      <div class="gateway-pill-group">
        <button
          v-for="opt in windowOptions"
          :key="String(opt.value)"
          type="button"
          class="gateway-pill-btn"
          :class="{ 'is-active': windowHours === opt.value }"
          @click="emit('changeWindow', opt.value)"
        >
          {{ opt.label }}
        </button>
      </div>
      <div class="gateway-inline-actions">
        <a-button
          size="mini"
          type="text"
          :disabled="activeBuckets.length === 0"
          @click="exportAnalyticsCsv"
        >
          <template #icon><Download :size="12" /></template>
          导出 CSV
        </a-button>
        <a-button size="mini" type="text" :loading="loading" @click="emit('refresh')">
          <template #icon><RefreshCw :size="12" /></template>
          刷新报表
        </a-button>
      </div>
    </div>

    <div class="gateway-kpis">
      <div class="gateway-kpi">
        <span>缓存命中率</span>
        <strong>{{ formatPercent(analytics?.cacheHitRate ?? 0) }}</strong>
        <small>
          缓存 {{ formatGatewayTokens(analytics?.totalCachedTokens) }}
          <template v-if="(analytics?.totalCacheSavedUsd ?? 0) > 0">
            · 省 {{ formatGatewayUsd(analytics?.totalCacheSavedUsd) }}
          </template>
        </small>
      </div>
      <div class="gateway-kpi">
        <span>粘性命中率</span>
        <strong>{{ stickyRate }}</strong>
        <small>{{ analytics?.stickyHitRequests ?? 0 }} / {{ analytics?.totalRequests ?? 0 }} 次</small>
      </div>
      <div class="gateway-kpi">
        <span>平均 / P95 耗时</span>
        <strong>{{ analytics?.avgLatencyMs ?? 0 }}ms</strong>
        <small>P95 {{ analytics?.p95LatencyMs ?? 0 }}ms</small>
      </div>
      <div class="gateway-kpi">
        <span>估算总费用</span>
        <strong>{{ formatGatewayUsd(analytics?.totalCostUsd) }}</strong>
        <small>
          跨协议 {{ analytics?.translatedRequests ?? 0 }} 次
          <template v-if="(analytics?.intentOffloadedRequests ?? 0) > 0">
            · 意图分流 {{ analytics?.intentOffloadedRequests }} 次
          </template>
        </small>
      </div>
    </div>

    <div class="gateway-card">
      <div class="gateway-card-head">
        <h4>请求趋势分布</h4>
        <span class="gateway-series-legend">
          <i class="is-ok" />成功
          <i class="is-err" />异常
        </span>
      </div>
      <div v-if="!analytics || analytics.totalRequests === 0" class="gateway-empty-note">
        所选时间窗口内暂无请求记录。通过本地网关发起调用后，此处将自动呈现时序趋势与多维成本报表（重启后自动持久化保留）。
      </div>
      <div v-else class="gateway-chart">
        <div
          v-for="(point, idx) in analytics.hourlySeries"
          :key="point.bucketStartMs"
          class="gateway-chart-col"
          :title="`${formatBucketLabel(point.bucketStartMs, windowHours)} · 请求 ${point.requests}（失败 ${point.failedRequests}）· Token ${formatGatewayTokens(point.tokens)} · ${formatGatewayUsd(point.costUsd)}`"
        >
          <div class="gateway-chart-bar-wrap">
            <div
              v-if="point.requests > 0"
              class="gateway-chart-bar"
              :style="{ height: `${Math.max(8, Math.round((point.requests / maxSeriesRequests) * 100))}%` }"
            >
              <div
                v-if="point.failedRequests > 0"
                class="gateway-chart-bar-err"
                :style="{ height: `${Math.round((point.failedRequests / point.requests) * 100)}%` }"
              />
            </div>
          </div>
          <span
            v-if="idx === 0 || idx === analytics.hourlySeries.length - 1 || idx % Math.max(1, Math.floor(analytics.hourlySeries.length / 6)) === 0"
            class="gateway-chart-label"
          >
            {{ formatBucketLabel(point.bucketStartMs, windowHours) }}
          </span>
        </div>
      </div>
    </div>

    <div class="gateway-card">
      <div class="gateway-card-head">
        <h4>多维消费与性能排行</h4>
        <div class="gateway-pill-group">
          <button type="button" class="gateway-pill-btn" :class="{ 'is-active': dimension === 'model' }" @click="dimension = 'model'">按模型</button>
          <button type="button" class="gateway-pill-btn" :class="{ 'is-active': dimension === 'provider' }" @click="dimension = 'provider'">按中转站</button>
          <button type="button" class="gateway-pill-btn" :class="{ 'is-active': dimension === 'group' }" @click="dimension = 'group'">按路由组</button>
        </div>
      </div>

      <div v-if="activeBuckets.length === 0" class="gateway-empty-note">
        暂无维度统计数据。
      </div>
      <div v-else class="gateway-bucket-list">
        <div
          v-for="bucket in activeBuckets"
          :key="bucket.key"
          class="gateway-bucket-row"
          :class="{ 'is-clickable': canInspectBucket(bucket) }"
          :title="canInspectBucket(bucket) ? `点击在实时请求流中筛选「${bucket.label}」` : undefined"
          @click="handleInspectBucket(bucket)"
        >
          <div class="gateway-bucket-top">
            <strong class="gateway-bucket-name">{{ bucket.label }}</strong>
            <div class="gateway-bucket-right">
              <span v-if="canInspectBucket(bucket)" class="gateway-bucket-jump">看日志 →</span>
              <span class="gateway-bucket-cost">{{ formatGatewayUsd(bucket.costUsd) }}</span>
            </div>
          </div>
          <div class="gateway-bucket-track">
            <div class="gateway-bucket-fill" :style="{ width: `${bucketPercent(bucket)}%` }" />
          </div>
          <div class="gateway-bucket-meta">
            <span>{{ bucket.requests }} 次（成功 {{ bucket.requests ? Math.round((bucket.successRequests / bucket.requests) * 100) : 0 }}%）</span>
            <span v-if="bucket.failoverRequests > 0">转移 {{ bucket.failoverRequests }} 次</span>
            <span>入 {{ formatGatewayTokens(bucket.inputTokens) }} / 出 {{ formatGatewayTokens(bucket.outputTokens) }}</span>
            <span v-if="bucket.cachedTokens > 0" class="gateway-bucket-cache">
              缓存 {{ formatGatewayTokens(bucket.cachedTokens) }}
              <template v-if="bucketCacheHitText(bucket)">（命中 {{ bucketCacheHitText(bucket) }}）</template>
            </span>
            <span>均耗 {{ bucket.avgLatencyMs }}ms</span>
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
  gap: 14px;
}

.gateway-analytics-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.gateway-inline-actions {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}

.gateway-pill-group {
  display: inline-flex;
  gap: 4px;
  padding: 2px;
  border-radius: 8px;
  background: var(--bg-subtle);
  border: 1px solid var(--border-subtle);
}

.gateway-pill-btn {
  padding: 4px 10px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--text-secondary);
  font-size: 11.5px;
  font-weight: 500;
  cursor: pointer;
}

.gateway-pill-btn.is-active {
  background: var(--bg-surface);
  color: var(--text-primary);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}

.gateway-kpis {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(135px, 1fr));
  gap: 8px;
}

.gateway-kpi {
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-subtle);
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.gateway-kpi span {
  font-size: 11px;
  color: var(--text-tertiary);
}

.gateway-kpi strong {
  font-size: 16px;
  font-weight: 700;
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.gateway-kpi small {
  font-size: 10.5px;
  color: var(--text-tertiary);
  font-variant-numeric: tabular-nums;
}

.gateway-card {
  padding: 14px;
  border-radius: 12px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-surface);
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.gateway-card h4 {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--text-primary);
}

.gateway-card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.gateway-series-legend {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--text-tertiary);
}

.gateway-series-legend i {
  display: inline-block;
  width: 8px;
  height: 8px;
  border-radius: 2px;
}

.gateway-series-legend i.is-ok {
  background: #3b82f6;
}

.gateway-series-legend i.is-err {
  background: #ef4444;
  margin-left: 6px;
}

.gateway-chart {
  display: flex;
  align-items: flex-end;
  gap: 4px;
  height: 124px;
  padding-top: 8px;
}

.gateway-chart-col {
  flex: 1;
  min-width: 0;
  height: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 4px;
}

.gateway-chart-bar-wrap {
  flex: 1;
  width: 100%;
  display: flex;
  align-items: flex-end;
  justify-content: center;
}

.gateway-chart-bar {
  width: 100%;
  max-width: 18px;
  border-radius: 4px 4px 1px 1px;
  background: rgba(59, 130, 246, 0.78);
  overflow: hidden;
  display: flex;
  flex-direction: column;
  justify-content: flex-start;
}

.gateway-chart-bar-err {
  width: 100%;
  background: #ef4444;
}

.gateway-chart-label {
  font-size: 10px;
  color: var(--text-tertiary);
  white-space: nowrap;
  font-variant-numeric: tabular-nums;
}

.gateway-empty-note {
  padding: 20px 12px;
  text-align: center;
  font-size: 12px;
  color: var(--text-tertiary);
}

.gateway-bucket-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.gateway-bucket-row {
  display: flex;
  flex-direction: column;
  gap: 5px;
  padding: 8px 10px;
  border-radius: 8px;
  border: 1px solid transparent;
  background: var(--bg-subtle);
  transition: border-color 0.14s ease, background-color 0.14s ease;
}

.gateway-bucket-row.is-clickable {
  cursor: pointer;
}

.gateway-bucket-row.is-clickable:hover {
  border-color: var(--accent-primary, #3b82f6);
}

.gateway-bucket-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12.5px;
}

.gateway-bucket-right {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.gateway-bucket-jump {
  font-size: 11px;
  color: var(--accent-primary, #3b82f6);
  opacity: 0;
  transition: opacity 0.14s ease;
}

.gateway-bucket-row.is-clickable:hover .gateway-bucket-jump {
  opacity: 1;
}

.gateway-bucket-cache {
  color: #059669;
  font-weight: 500;
}

.gateway-bucket-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.gateway-bucket-cost {
  font-weight: 700;
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.gateway-bucket-track {
  height: 5px;
  border-radius: 999px;
  background: var(--border-subtle);
  overflow: hidden;
}

.gateway-bucket-fill {
  height: 100%;
  border-radius: 999px;
  background: linear-gradient(90deg, #3b82f6, #10b981);
}

.gateway-bucket-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  font-size: 11px;
  color: var(--text-tertiary);
  font-variant-numeric: tabular-nums;
}
</style>
