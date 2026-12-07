<script setup lang="ts">
import { computed, ref } from "vue";
import { ArrowUpDown, CheckSquare, GripVertical, RefreshCw, Sparkles, X } from "@lucide/vue";
import RadioChoiceGroup from "./RadioChoiceGroup.vue";
import WorkspaceLayoutSwitch from "./WorkspaceLayoutSwitch.vue";
import type { WorkspaceLayout } from "../stores/workspace-layout";
import {
  providerFilters,
  type ProviderFilterCounts,
  type ProviderFilter,
} from "../utils/provider-filters";
import {
  providerSortOptions,
  type ProviderSortMode,
} from "../utils/provider-sort";

const props = withDefaults(defineProps<{
  filter: ProviderFilter;
  counts: ProviderFilterCounts;
  visibleCount: number;
  totalCount: number;
  hasSearch: boolean;
  layout: WorkspaceLayout;
  sortMode?: ProviderSortMode;
  refreshableVisibleCount?: number;
  refreshInProgress?: boolean;
  batchMode?: boolean;
}>(), {
  sortMode: "manual",
  refreshableVisibleCount: 0,
  refreshInProgress: false,
  batchMode: false,
});

const emit = defineEmits<{
  select: [filter: ProviderFilter];
  reset: [];
  recommend: [];
  refreshFiltered: [];
  toggleBatchMode: [];
  "update:layout": [layout: WorkspaceLayout];
  "update:sortMode": [mode: ProviderSortMode];
}>();

const filtersRef = ref<HTMLElement | null>(null);
const filtered = computed(() => props.filter !== "all" || props.hasSearch);
const visibleFilters = computed(() =>
  providerFilters.filter((option) => {
    if (option.value === "pinned") {
      return props.counts.pinned > 0 || props.filter === "pinned";
    }
    if (option.value === "gateway") {
      return props.counts.gateway > 0 || props.filter === "gateway";
    }
    return true;
  }),
);

function reset() {
  emit("reset");
  filtersRef.value
    ?.querySelector<HTMLInputElement>('input[type="radio"]')
    ?.focus({ preventScroll: true });
}

function handleSortChange(event: Event) {
  const value = (event.target as HTMLSelectElement).value as ProviderSortMode;
  emit("update:sortMode", value);
}
</script>

<template>
  <div ref="filtersRef" class="provider-board-toolbar">
    <RadioChoiceGroup
      :model-value="filter"
      :options="visibleFilters"
      label="筛选中转站"
      class="provider-board-filters"
      option-class="provider-board-filter-option"
      @update:model-value="emit('select', $event)"
    >
      <template #default="{ option }">
        <span>{{ option.label }}</span>
        <span class="provider-board-filter-count">{{
          counts[option.value]
        }}</span>
      </template>
    </RadioChoiceGroup>
    <div v-if="filtered" class="provider-board-filter-summary">
      <span
        role="status"
        aria-live="polite"
        aria-atomic="true"
        :aria-label="`显示 ${visibleCount} / ${totalCount} 个中转站`"
        :title="`显示 ${visibleCount} / ${totalCount} 个中转站`"
        >{{ visibleCount }} / {{ totalCount }}</span
      >
      <button
        v-if="refreshableVisibleCount > 0"
        type="button"
        class="provider-board-refresh-filtered"
        :disabled="refreshInProgress"
        :title="`仅刷新当前筛选出的 ${refreshableVisibleCount} 个启用中转站`"
        @click="emit('refreshFiltered')"
      >
        <RefreshCw :size="12" aria-hidden="true" />
        刷新当前 ({{ refreshableVisibleCount }})
      </button>
      <button
        type="button"
        aria-label="重置筛选"
        title="清除全部筛选条件"
        @click="reset"
      >
        <X :size="13" aria-hidden="true" />
      </button>
    </div>
    <span v-else-if="sortMode === 'manual'" class="provider-board-sort-hint">
      <GripVertical :size="13" aria-hidden="true" />
      拖拽排序
    </span>
    <label class="provider-board-sort-select" title="调整卡片排序方式">
      <ArrowUpDown :size="12" aria-hidden="true" />
      <select
        :value="sortMode"
        aria-label="排序方式"
        @change="handleSortChange"
      >
        <option
          v-for="option in providerSortOptions"
          :key="option.value"
          :value="option.value"
        >{{ option.label }}</option>
      </select>
    </label>
    <WorkspaceLayoutSwitch
      :model-value="layout"
      @update:model-value="emit('update:layout', $event)"
    />
    <button
      type="button"
      class="provider-board-recommend"
      :class="{ 'is-active': batchMode }"
      aria-label="切换批量多选模式"
      title="批量选择卡片进行刷新、置顶或一键加入本地网关"
      @click="emit('toggleBatchMode')"
    >
      <CheckSquare :size="13" aria-hidden="true" />
      {{ batchMode ? "退出多选" : "多选" }}
    </button>
    <button
      type="button"
      class="provider-board-recommend"
      aria-label="打开中转站推荐"
      title="按余额、额度窗口、测活和价格排序"
      @click="emit('recommend')"
    >
      <Sparkles :size="13" aria-hidden="true" />
      推荐
    </button>
  </div>
</template>
