<script setup lang="ts">
import type { CSSProperties } from "vue";
import { computed, useId } from "vue";
import {
  Clock3,
  Folder,
  MessageSquare,
  MoreHorizontal,
  Play,
  Terminal,
} from "@lucide/vue";
import type { AgentProject } from "../../stores/agent-project-types";
import type { AgentProjectPreference } from "../../stores/agent-project-preference-types";
import type { AgentRuntimeSession } from "../../stores/provider-types";
import {
  formatProjectNumber,
  projectFolderAccent,
  projectName,
  projectRelativeTime,
  type AgentProjectCardSize,
  type AgentProjectViewMode,
} from "../../utils/agent-project-display";
import { fullAgentCliLabel } from "../../utils/cli-environment";
import AgentCliIcon from "../AgentCliIcon.vue";

const props = withDefaults(
  defineProps<{
    project: AgentProject;
    preference: AgentProjectPreference;
    mode: AgentProjectViewMode;
    size?: AgentProjectCardSize;
    offset?: number;
    selected?: boolean;
    runningSessions: AgentRuntimeSession[];
    now: number;
    busy?: boolean;
    canLaunch?: boolean;
    activatingId?: string | null;
  }>(),
  {
    size: "md",
    offset: undefined,
    selected: false,
    busy: false,
    canLaunch: false,
    activatingId: null,
  },
);
const emit = defineEmits<{
  open: [project: AgentProject];
  resume: [project: AgentProject];
  launch: [project: AgentProject];
  contextMenu: [event: MouseEvent, project: AgentProject];
}>();

const folderPathId = `bh-folder-path-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
const clipId = `${folderPathId}-clip`;
const name = computed(() => projectName(props.project.path));
const accentStyle = computed<CSSProperties>(() => {
  const accent = projectFolderAccent(props.project, props.preference);
  return {
    "--agent-project-accent": accent,
    "--folder-clip": `url(#${clipId})`,
  } as CSSProperties;
});
const lastLabel = computed(() =>
  projectRelativeTime(props.project.lastActivity, props.now),
);
const note = computed(() => props.preference.note.trim());
const visibleAgents = computed(() => props.project.agents.slice(0, 3));
const remainingAgents = computed(() =>
  Math.max(0, props.project.agents.length - visibleAgents.value.length),
);
const runningCount = computed(() => props.runningSessions.length);
const terminalSession = computed(
  () =>
    props.runningSessions.find((session) => session.actions.canActivateTerminal) ??
    null,
);
const canOpenTerminal = computed(() => Boolean(terminalSession.value));
const runningLabel = computed(() =>
  runningCount.value > 1 ? `${runningCount.value} 个运行中` : "运行中",
);
const primaryBusy = computed(
  () =>
    props.busy ||
    props.runningSessions.some(
      (session) => session.runtimeId === props.activatingId,
    ),
);
const glyphSize = computed(() =>
  props.size === "lg" ? 70 : props.size === "sm" ? 42 : 56,
);
const offsetClass = computed(() =>
  props.mode === "stage" && props.offset !== undefined
    ? `is-offset-${props.offset}`
    : null,
);
const agentsLabel = computed(() =>
  props.project.agents
    .map(
      (agent) => `${fullAgentCliLabel(agent.cliKind)} · ${agent.sessions} 个会话`,
    )
    .join("，"),
);
</script>

<template>
  <article
    v-if="mode !== 'list'"
    class="agent-project-folder"
    :class="[
      `is-size-${size}`,
      offsetClass,
      {
        'is-stage': mode === 'stage',
        'is-selected': selected,
        'is-running': runningCount > 0,
        'is-hidden-project': preference.hidden,
      },
    ]"
    :style="accentStyle"
    tabindex="0"
    role="button"
    :aria-label="`打开项目 ${name}`"
    :aria-busy="busy"
    @click="emit('open', project)"
    @keydown.enter.self="emit('open', project)"
    @keydown.space.self.prevent="emit('open', project)"
    @contextmenu.prevent.stop="emit('contextMenu', $event, project)"
  >
    <svg
      class="agent-project-folder-clip-defs"
      width="0"
      height="0"
      aria-hidden="true"
      focusable="false"
    >
      <defs>
        <path
          :id="folderPathId"
          d="M0.071 1H0.929C0.968 1 1 0.968 1 0.929V0.516C1 0.477 0.968 0.445 0.929 0.445H0.65C0.6 0.445 0.585 0.428 0.56 0.395C0.535 0.362 0.51 0.34 0.46 0.34H0.071C0.032 0.34 0 0.372 0 0.411V0.929C0 0.968 0.032 1 0.071 1Z"
          vector-effect="non-scaling-stroke"
        />
        <clipPath :id="clipId" clipPathUnits="objectBoundingBox">
          <use :href="`#${folderPathId}`" />
        </clipPath>
      </defs>
    </svg>

    <span class="agent-project-folder-back" aria-hidden="true" />
    <span class="agent-project-folder-sheet" aria-hidden="true">
      <span class="agent-project-folder-sheet-glyph">
        <Folder :size="glyphSize" :stroke-width="1.6" />
      </span>
    </span>

    <span v-if="runningCount" class="agent-project-folder-live">
      <i aria-hidden="true" />{{ runningLabel }}
    </span>

    <!-- 袋口：前袋、描边、文字和按钮同属一层，悬停时整层以底边为铰链往外倒。 -->
    <span class="agent-project-folder-flap">
      <span class="agent-project-folder-front" aria-hidden="true" />
      <svg
        class="agent-project-folder-rim"
        viewBox="0 0 100 100"
        preserveAspectRatio="none"
        aria-hidden="true"
        focusable="false"
      >
        <use
          :href="`#${folderPathId}`"
          transform="scale(100)"
          fill="none"
          stroke="rgba(255, 255, 255, 0.3)"
          stroke-linejoin="round"
        />
      </svg>

      <span class="agent-project-folder-pocket">
        <span class="agent-project-folder-title">
          <strong :title="note ? `${name} · ${note}` : project.path">{{ name }}</strong>
        </span>

        <span class="agent-project-folder-status">
          <span class="agent-project-folder-status-text">
            <i aria-hidden="true" />{{ project.sessions }} 会话 · {{ lastLabel }}
          </span>
        </span>

        <span v-if="note" class="agent-project-folder-note">{{ note }}</span>

        <span class="agent-project-folder-foot">
          <span class="agent-project-folder-agents" :title="agentsLabel">
            <AgentCliIcon
              v-for="agent in visibleAgents"
              :key="agent.cliKind"
              :kind="agent.cliKind"
              :size="16"
            />
            <span v-if="remainingAgents" class="agent-project-agent-more">+{{ remainingAgents }}</span>
          </span>
        </span>
      </span>

      <span class="agent-project-folder-actions">
        <button
          v-if="canLaunch"
          type="button"
          class="agent-project-folder-icon"
          aria-label="在此项目目录一键新开 CLI"
          title="在此项目目录新开临时 CLI"
          @click.stop="emit('launch', project)"
        >
          <Terminal :size="14" />
        </button>
        <button
          type="button"
          class="agent-project-folder-icon"
          aria-label="更多操作"
          title="更多操作"
          @click.stop="emit('contextMenu', $event, project)"
        >
          <MoreHorizontal :size="15" />
        </button>
        <button
          type="button"
          class="agent-project-folder-open"
          :disabled="busy"
          :title="canOpenTerminal ? '切回运行中的终端' : '继续最近会话'"
          @click.stop="emit('resume', project)"
        >
          <span v-if="primaryBusy" class="agent-project-spinner" />
          <Play v-else :size="12" fill="currentColor" />
          {{ canOpenTerminal ? "终端" : "继续" }}
        </button>
      </span>
    </span>
  </article>

  <article
    v-else
    class="agent-project-row"
    :class="{
      'is-selected': selected,
      'is-running': runningCount > 0,
      'is-hidden-project': preference.hidden,
    }"
    :style="accentStyle"
    tabindex="0"
    role="button"
    :aria-label="`打开项目 ${name}`"
    :aria-busy="busy"
    @click="emit('open', project)"
    @keydown.enter.self="emit('open', project)"
    @keydown.space.self.prevent="emit('open', project)"
    @contextmenu.prevent.stop="emit('contextMenu', $event, project)"
  >
    <span class="agent-project-row-folder" aria-hidden="true">
      <Folder :size="16" fill="currentColor" :stroke-width="0.9" />
    </span>
    <span class="agent-project-row-ident">
      <strong :title="name">{{ name }}</strong>
      <span :title="project.path">{{ project.path }}</span>
    </span>
    <span class="agent-project-row-cell is-agents" :title="agentsLabel">
      <AgentCliIcon
        v-for="agent in visibleAgents"
        :key="agent.cliKind"
        :kind="agent.cliKind"
        :size="13"
      />
      <em v-if="remainingAgents">+{{ remainingAgents }}</em>
      <span v-if="runningCount" class="agent-project-row-live" :title="runningLabel"><i /></span>
    </span>
    <span class="agent-project-row-cell is-metric">
      <MessageSquare :size="11" />{{ formatProjectNumber(project.sessions) }}
    </span>
    <span class="agent-project-row-cell is-time">
      <Clock3 :size="11" />{{ lastLabel }}
    </span>
    <span class="agent-project-row-actions">
      <button
        v-if="canLaunch"
        type="button"
        class="agent-project-folder-icon"
        aria-label="在此项目目录一键新开 CLI"
        title="在此项目目录新开临时 CLI"
        @click.stop="emit('launch', project)"
      >
        <Terminal :size="14" />
      </button>
      <button
        type="button"
        class="agent-project-folder-open is-row"
        :disabled="busy"
        :title="canOpenTerminal ? '切回运行中的终端' : '继续最近会话'"
        @click.stop="emit('resume', project)"
      >
        <span v-if="primaryBusy" class="agent-project-spinner" />
        <Play v-else :size="11" fill="currentColor" />
        {{ canOpenTerminal ? "终端" : "继续" }}
      </button>
      <button
        type="button"
        class="agent-project-folder-icon"
        aria-label="更多操作"
        @click.stop="emit('contextMenu', $event, project)"
      >
        <MoreHorizontal :size="15" />
      </button>
    </span>
  </article>
</template>
