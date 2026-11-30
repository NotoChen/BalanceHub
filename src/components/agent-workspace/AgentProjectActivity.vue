<script setup lang="ts">
import { computed } from "vue";
import type { AgentProjectMonth } from "../../stores/agent-project-types";
import { projectMonthSeries } from "../../utils/agent-project-display";

const props = withDefaults(
  defineProps<{
    activity?: AgentProjectMonth[];
    months?: number;
    compact?: boolean;
    now?: Date;
  }>(),
  { activity: () => [], months: 12, compact: false },
);

const series = computed(() =>
  projectMonthSeries(props.activity, props.months, props.now ?? new Date()),
);
const maximum = computed(() =>
  Math.max(1, ...series.value.map((entry) => entry.sessions)),
);
const total = computed(() =>
  series.value.reduce((sum, entry) => sum + entry.sessions, 0),
);
const label = computed(
  () =>
    `近 ${props.months} 个月共 ${total.value} 个会话：${series.value
      .map((entry) => `${entry.fullLabel} ${entry.sessions}`)
      .join("，")}`,
);

function height(entry: { sessions: number }) {
  if (!entry.sessions) return "4%";
  return `${Math.max(12, Math.round((entry.sessions / maximum.value) * 100))}%`;
}
</script>

<template>
  <div
    class="agent-project-activity-chart"
    :class="{ 'is-compact': compact }"
    role="img"
    :aria-label="label"
  >
    <div class="agent-project-activity-bars" aria-hidden="true">
      <span
        v-for="(entry, index) in series"
        :key="entry.month"
        :class="{ 'is-empty': entry.sessions === 0, 'is-current': index === series.length - 1 }"
        :style="{ height: height(entry) }"
        :title="`${entry.fullLabel} · ${entry.sessions} 个会话`"
      />
    </div>
    <div v-if="!compact" class="agent-project-activity-labels" aria-hidden="true">
      <span
        v-for="(entry, index) in series"
        :key="entry.month"
        :class="{ 'is-visible': index === 0 || index === series.length - 1 || index % 3 === 0 }"
        >{{ entry.label }}</span
      >
    </div>
  </div>
</template>
