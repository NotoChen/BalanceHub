<script setup lang="ts">
import { computed, ref } from "vue";
import { Activity, ArrowLeftRight, CheckCircle2, CircleAlert, CircleDashed, MinusCircle } from "@lucide/vue";
import AgentCliIcon from "../AgentCliIcon.vue";
import type { AgentAssetCatalog, AgentCatalogAction, AgentCatalogAsset } from "../../stores/agent-catalog-types";
import type { AgentCliDescriptor, AgentCliKind } from "../../stores/provider-types";
import { agentCatalogAgentControls, type AgentCatalogAgentControl } from "../../utils/agent-catalog-row";

const props = defineProps<{
  assets: AgentCatalogAsset[];
  catalog: AgentAssetCatalog;
  agents: AgentCliDescriptor[];
  labels: ReadonlyMap<AgentCliKind, string>;
  busy: (assetId: string) => boolean;
  agentFilter?: AgentCliKind | null;
}>();

const emit = defineEmits<{
  detail: [id: string, feature?: string];
  action: [id: string, action: AgentCatalogAction, targets?: string[]];
  manage: [id: string, kind: AgentCliKind | null];
}>();

const onlyDiffs = ref(false);
const showAllCapable = ref(false);

const installedKinds = computed(() => {
  const set = new Set<AgentCliKind>();
  for (const installation of props.catalog.inventory.installations) {
    set.add(installation.agentKind);
  }
  return set;
});

const activeAssetKinds = computed(() => {
  const set = new Set<AgentCliKind>();
  for (const asset of props.assets) {
    for (const binding of asset.bindings) {
      set.add(binding.native.agentKind);
    }
  }
  return set;
});

const capableKinds = computed(() => {
  const categories = new Set(props.assets.map((asset) => asset.category));
  const set = new Set<AgentCliKind>();
  for (const capability of props.catalog.inventory.capabilities) {
    if (capability.assets.some((item) => categories.has(item.category))) {
      set.add(capability.agentKind);
    }
  }
  return set;
});

const columns = computed<AgentCliKind[]>(() => {
  if (props.agentFilter) return [props.agentFilter];
  const order = props.agents.map((agent) => agent.kind);
  const rank = new Map<AgentCliKind, number>(order.map((kind, index) => [kind, index]));
  const picked = new Set<AgentCliKind>();
  for (const kind of installedKinds.value) {
    if (capableKinds.value.size === 0 || capableKinds.value.has(kind) || activeAssetKinds.value.has(kind)) {
      picked.add(kind);
    }
  }
  for (const kind of activeAssetKinds.value) {
    picked.add(kind);
  }
  if (showAllCapable.value || picked.size === 0) {
    for (const kind of capableKinds.value) {
      picked.add(kind);
    }
  }
  return [...picked].sort((left, right) => (rank.get(left) ?? 999) - (rank.get(right) ?? 999));
});

interface MatrixRow {
  asset: AgentCatalogAsset;
  cells: Map<AgentCliKind, AgentCatalogAgentControl>;
  presentCount: number;
  missingCount: number;
  hasDiff: boolean;
}

const matrixRows = computed<MatrixRow[]>(() => {
  const cols = columns.value;
  return props.assets.map((asset) => {
    const controls = agentCatalogAgentControls(asset, props.labels, props.agentFilter);
    const cells = new Map<AgentCliKind, AgentCatalogAgentControl>();
    for (const control of controls) {
      cells.set(control.kind, control);
    }
    let presentCount = 0;
    let missingCount = 0;
    for (const kind of cols) {
      const cell = cells.get(kind);
      if (cell && cell.state !== "missing") presentCount += 1;
      else missingCount += 1;
    }
    const hasDiff = cols.length > 1 && presentCount > 0 && missingCount > 0;
    return { asset, cells, presentCount, missingCount, hasDiff };
  });
});

const diffRowCount = computed(() => matrixRows.value.filter((row) => row.hasDiff).length);
const visibleRows = computed(() =>
  onlyDiffs.value ? matrixRows.value.filter((row) => row.hasDiff) : matrixRows.value,
);

function cellTone(control: AgentCatalogAgentControl | undefined): string {
  if (!control || control.state === "missing" || control.state === "notInstalled") return "is-missing";
  if (control.state === "enabled") return "is-active";
  if (control.state === "disabled") return "is-disabled";
  if (control.state === "blocked" || control.state === "invalid") return "is-error";
  return "is-warning";
}

function cellTitle(kind: AgentCliKind, control: AgentCatalogAgentControl | undefined): string {
  const label = props.labels.get(kind) ?? kind;
  if (!control) return `${label}：未配置`;
  return `${label}：${control.summary || control.stateLabel}`;
}
</script>

<template>
  <div class="agent-catalog-matrix" role="region" aria-label="跨 Agent 能力对比与对齐矩阵">
    <div class="agent-catalog-matrix-bar">
      <div class="agent-catalog-matrix-summary">
        <span>已聚焦 <strong>{{ columns.length }}</strong> 个{{ showAllCapable ? '支持该能力的' : '已安装/已配置的' }} Agent</span>
        <span v-if="diffRowCount > 0" class="agent-catalog-matrix-diff-pill">{{ diffRowCount }} 项存在跨 Agent 缺失，可一键对齐</span>
        <span v-else-if="columns.length > 1" class="agent-catalog-matrix-aligned-pill">当前视图内已对齐</span>
      </div>
      <div class="agent-catalog-matrix-toggles">
        <a-button
          v-if="diffRowCount > 0"
          size="mini"
          :type="onlyDiffs ? 'primary' : 'outline'"
          @click="onlyDiffs = !onlyDiffs"
        >
          {{ onlyDiffs ? '查看全部项' : `仅看差异 (${diffRowCount})` }}
        </a-button>
        <a-button
          v-if="!agentFilter && capableKinds.size > installedKinds.size"
          size="mini"
          type="text"
          @click="showAllCapable = !showAllCapable"
        >
          {{ showAllCapable ? '仅看已安装 Agent' : `展开全部支持 Agent (${capableKinds.size})` }}
        </a-button>
      </div>
    </div>

    <div v-if="!visibleRows.length" class="agent-catalog-matrix-empty">
      当前筛选下没有存在跨 Agent 差异的资产。
    </div>
    <div v-else class="agent-catalog-matrix-scroll">
      <table class="agent-catalog-matrix-table">
        <thead>
          <tr>
            <th class="col-asset">资产</th>
            <th v-for="kind in columns" :key="kind" class="col-agent" :title="labels.get(kind) ?? kind">
              <span class="agent-catalog-matrix-head">
                <AgentCliIcon :kind="kind" :size="15" />
                <span>{{ labels.get(kind) ?? kind }}</span>
              </span>
            </th>
            <th class="col-actions">覆盖 / 操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="row in visibleRows" :key="row.asset.id" :class="{ 'has-diff': row.hasDiff }">
            <td class="col-asset">
              <button
                type="button"
                class="agent-catalog-matrix-name"
                :title="row.asset.name"
                @click="emit('detail', row.asset.id)"
              >
                {{ row.asset.name }}
              </button>
            </td>
            <td v-for="kind in columns" :key="kind" class="col-agent">
              <button
                type="button"
                class="agent-catalog-matrix-cell"
                :class="cellTone(row.cells.get(kind))"
                :title="cellTitle(kind, row.cells.get(kind))"
                @click="emit('detail', row.asset.id)"
              >
                <CheckCircle2 v-if="row.cells.get(kind)?.state === 'enabled'" :size="14" aria-hidden="true" />
                <MinusCircle v-else-if="row.cells.get(kind)?.state === 'disabled'" :size="14" aria-hidden="true" />
                <CircleAlert
                  v-else-if="row.cells.get(kind)?.state === 'blocked' || row.cells.get(kind)?.state === 'invalid'"
                  :size="14"
                  aria-hidden="true"
                />
                <CircleDashed v-else :size="14" aria-hidden="true" />
                <span>{{ row.cells.get(kind)?.stateLabel || '未配置' }}</span>
              </button>
            </td>
            <td class="col-actions">
              <div class="agent-catalog-matrix-ops">
                <span class="agent-catalog-matrix-coverage" :class="{ 'is-partial': row.hasDiff }">
                  {{ row.presentCount }}/{{ columns.length }}
                </span>
                <a-button
                  v-if="row.asset.application.available && row.missingCount > 0"
                  size="mini"
                  type="outline"
                  :loading="busy(row.asset.id)"
                  @click="emit('action', row.asset.id, 'applyDefinition')"
                >
                  <template #icon><ArrowLeftRight :size="12" /></template>
                  对齐
                </a-button>
                <a-button
                  v-if="row.asset.category === 'mcp'"
                  size="mini"
                  type="text"
                  title="打开 MCP 详情与连接检查"
                  @click="emit('detail', row.asset.id)"
                >
                  <template #icon><Activity :size="12" /></template>
                  测活
                </a-button>
              </div>
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </div>
</template>

<style scoped>
.agent-catalog-matrix {
  display: flex;
  flex-direction: column;
  gap: 10px;
  min-height: 0;
  flex: 1 1 auto;
}
.agent-catalog-matrix-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 8px 12px;
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  background: var(--color-fill-1);
  font-size: 12px;
  color: var(--color-text-2);
}
.agent-catalog-matrix-summary,
.agent-catalog-matrix-toggles,
.agent-catalog-matrix-ops {
  display: inline-flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
}
.agent-catalog-matrix-diff-pill {
  padding: 1px 8px;
  border-radius: 999px;
  background: rgba(var(--orange-6), 0.12);
  color: rgb(var(--orange-6));
  font-weight: 500;
}
.agent-catalog-matrix-aligned-pill {
  padding: 1px 8px;
  border-radius: 999px;
  background: rgba(var(--green-6), 0.12);
  color: rgb(var(--green-6));
}
.agent-catalog-matrix-scroll {
  overflow: auto;
  border: 1px solid var(--color-border-2);
  border-radius: 8px;
  background: var(--color-bg-2);
}
.agent-catalog-matrix-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 12px;
}
.agent-catalog-matrix-table th,
.agent-catalog-matrix-table td {
  padding: 8px 10px;
  border-bottom: 1px solid var(--color-border-1);
  text-align: left;
  white-space: nowrap;
}
.agent-catalog-matrix-table thead th {
  position: sticky;
  top: 0;
  z-index: 1;
  background: var(--color-fill-2);
  color: var(--color-text-2);
  font-weight: 600;
}
.agent-catalog-matrix-table tbody tr.has-diff {
  background: rgba(var(--orange-6), 0.03);
}
.agent-catalog-matrix-head {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
.agent-catalog-matrix-name {
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--color-text-1);
  font-weight: 600;
  cursor: pointer;
  max-width: 240px;
  overflow: hidden;
  text-overflow: ellipsis;
}
.agent-catalog-matrix-name:hover {
  color: rgb(var(--primary-6));
}
.agent-catalog-matrix-cell {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 2px 8px;
  border: 1px solid transparent;
  border-radius: 999px;
  background: transparent;
  font-size: 11px;
  cursor: pointer;
}
.agent-catalog-matrix-cell.is-active {
  color: rgb(var(--green-6));
  background: rgba(var(--green-6), 0.1);
}
.agent-catalog-matrix-cell.is-disabled {
  color: var(--color-text-3);
  background: var(--color-fill-2);
}
.agent-catalog-matrix-cell.is-error {
  color: rgb(var(--red-6));
  background: rgba(var(--red-6), 0.1);
}
.agent-catalog-matrix-cell.is-warning {
  color: rgb(var(--orange-6));
  background: rgba(var(--orange-6), 0.1);
}
.agent-catalog-matrix-cell.is-missing {
  color: var(--color-text-4);
  border-color: var(--color-border-2);
}
.agent-catalog-matrix-coverage {
  font-variant-numeric: tabular-nums;
  color: var(--color-text-3);
  font-size: 11px;
}
.agent-catalog-matrix-coverage.is-partial {
  color: rgb(var(--orange-6));
  font-weight: 600;
}
.agent-catalog-matrix-empty {
  padding: 28px 16px;
  text-align: center;
  color: var(--color-text-3);
  font-size: 13px;
}
</style>
