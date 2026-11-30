<script setup lang="ts">
import type { Component } from "vue";
import {
  Clock3,
  EyeOff,
  Layers,
  Play,
} from "@lucide/vue";
import type { AgentProjectColor } from "../../stores/agent-project-preference-types";
import { agentProjectColors } from "../../stores/agent-project-preference-types";
import type { AgentCliKind } from "../../stores/provider-types";
import {
  agentProjectColorHex,
  type AgentProjectSmartFolder,
} from "../../utils/agent-project-display";
import AgentCliIcon from "../AgentCliIcon.vue";

const props = defineProps<{
  smart: AgentProjectSmartFolder;
  counts: {
    all: number;
    running: number;
    recent: number;
    hidden: number;
  };
  agentFilter: AgentCliKind | "all";
  agentOptions: { kind: AgentCliKind; label: string; count: number }[];
  colorFilter: AgentProjectColor | "all";
  colorCounts: Partial<Record<AgentProjectColor, number>>;
  syncing?: boolean;
}>();
const emit = defineEmits<{
  selectSmart: [value: AgentProjectSmartFolder];
  selectAgent: [kind: AgentCliKind | "all"];
  selectColor: [color: AgentProjectColor | "all"];
}>();

const smartFolders: {
  value: AgentProjectSmartFolder;
  label: string;
  icon: Component;
}[] = [
  { value: "all", label: "全部项目", icon: Layers },
  { value: "running", label: "运行中", icon: Play },
  { value: "recent", label: "最近活跃", icon: Clock3 },
  { value: "hidden", label: "已隐藏", icon: EyeOff },
];
</script>

<template>
  <aside class="agent-project-sidebar" aria-label="项目筛选">
    <section class="agent-project-side-group">
      <span class="agent-project-side-title">智能文件夹</span>
      <button
        v-for="item in smartFolders"
        :key="item.value"
        type="button"
        class="agent-project-side-row"
        :class="{ 'is-active': smart === item.value }"
        :aria-pressed="smart === item.value"
        @click="emit('selectSmart', item.value)"
      >
        <span class="agent-project-side-icon"><component :is="item.icon" :size="15" /></span>
        <span>{{ item.label }}</span>
        <em>{{ counts[item.value] }}</em>
      </button>
    </section>

    <section v-if="agentOptions.length" class="agent-project-side-group">
      <span class="agent-project-side-title">Agent</span>
      <button
        type="button"
        class="agent-project-side-row"
        :class="{ 'is-active': agentFilter === 'all' }"
        @click="emit('selectAgent', 'all')"
      >
        <span class="agent-project-side-icon"><Layers :size="14" /></span>
        <span>全部 Agent</span>
        <em>{{ counts.all }}</em>
      </button>
      <button
        v-for="agent in agentOptions"
        :key="agent.kind"
        type="button"
        class="agent-project-side-row"
        :class="{ 'is-active': agentFilter === agent.kind }"
        @click="emit('selectAgent', agent.kind)"
      >
        <span class="agent-project-side-icon is-agent">
          <AgentCliIcon :kind="agent.kind" :size="14" />
        </span>
        <span>{{ agent.label }}</span>
        <em>{{ agent.count }}</em>
      </button>
    </section>

    <section class="agent-project-side-group is-colors">
      <span class="agent-project-side-title">颜色</span>
      <div class="agent-project-side-colors">
        <button
          type="button"
          class="agent-project-side-color is-all"
          :class="{ 'is-active': colorFilter === 'all' }"
          aria-label="全部颜色"
          title="全部颜色"
          @click="emit('selectColor', 'all')"
        >
          <Layers :size="11" />
        </button>
        <button
          v-for="color in agentProjectColors"
          :key="color.value"
          type="button"
          class="agent-project-side-color"
          :class="{ 'is-active': colorFilter === color.value }"
          :style="{ '--side-color': agentProjectColorHex[color.value] }"
          :aria-label="`${color.label}色项目`"
          :aria-pressed="colorFilter === color.value"
          :title="`${color.label}色 · ${colorCounts[color.value] ?? 0} 个项目`"
          @click="emit('selectColor', colorFilter === color.value ? 'all' : color.value)"
        />
      </div>
    </section>

    <div v-if="props.syncing" class="agent-project-side-footer">
      正在保存整理结果…
    </div>
  </aside>
</template>
