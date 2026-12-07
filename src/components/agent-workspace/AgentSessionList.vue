<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from "vue";
import { useVirtualizer } from "@tanstack/vue-virtual";
import { ArrowRight, Check, Copy, ExternalLink, FileText, FolderOpen, MoreHorizontal, Terminal } from "@lucide/vue";
import { Message } from "@arco-design/web-vue";
import { openLocalDirectory } from "../../api/app";
import { isWebHost } from "../../api/transport";
import type {
  AgentCliDescriptor,
  AgentRuntimeSession,
} from "../../stores/provider-types";
import type {
  AgentSessionRow,
} from "../../stores/agent-session-types";
import type { SessionListPosition } from "../../stores/session-reader-types";
import { copyText } from "../../composables/useClipboard";
import {
  groupSessionRowsByDay,
  sessionModelLabel,
  sessionTime,
} from "../../utils/agent-session-display";
import { normalizeProjectPath, projectName } from "../../utils/agent-project-display";
import AgentCliIcon from "../AgentCliIcon.vue";
import AgentSessionRelation from "./AgentSessionRelation.vue";
import SessionHighlight from "./SessionHighlight.vue";

const props = withDefaults(
  defineProps<{
    rows: AgentSessionRow[];
    agents?: readonly AgentCliDescriptor[];
    selectedSessionRef?: string;
    selectionMode?: boolean;
    allowResume?: boolean;
    allowRelocation?: boolean;
    /** Offer "只看此项目" in the per-row menu. */
    allowWorkspaceFilter?: boolean;
    resumeBusy?: (sessionRef: string) => boolean;
    runtimeSessions?: AgentRuntimeSession[];
    activatingId?: string | null;
    disabled?: boolean;
    positionKey?: string;
    position?: SessionListPosition | null;
    /** Per-project accent for the record strip and project chip. */
    projectAccent?: (path: string | null) => string | null;
  }>(),
  {
    agents: () => [],
    selectedSessionRef: "",
    selectionMode: false,
    allowResume: false,
    allowRelocation: false,
    allowWorkspaceFilter: false,
    runtimeSessions: () => [],
    activatingId: null,
    disabled: false,
    positionKey: "",
    position: null,
  },
);
const emit = defineEmits<{
  select: [row: AgentSessionRow];
  detail: [row: AgentSessionRow];
  resume: [row: AgentSessionRow];
  relocate: [row: AgentSessionRow];
  workspaceFilter: [workspaceId: string];
  parent: [sessionRef: string];
  activate: [session: AgentRuntimeSession];
  position: [position: SessionListPosition];
}>();
const viewport = ref<HTMLElement | null>(null);
const initialPosition =
  props.position?.key === props.positionKey ? props.position : null;
const entries = computed(() => {
  const labels = new Map(
    props.agents.map((agent) => [agent.kind, agent.label]),
  );
  const terminals = new Map(
    props.runtimeSessions
      .filter((session) => session.actions.canActivateTerminal)
      .map((session) => [session.runtimeId, session]),
  );
  return groupSessionRowsByDay(props.rows).map(
    ({ row, heading }) => {
      return {
        row,
        heading,
        label: `${labels.get(row.session.cliKind) || row.session.cliKind}${row.runtimeScope.kind === "wsl" ? ` · ${row.runtimeLabel}` : ""}`,
        terminals: [...new Set(row.runtimeIds)].flatMap((id) => {
          const terminal = terminals.get(id);
          return terminal ? [terminal] : [];
        }),
      };
    },
  );
});
const virtual = useVirtualizer(
  computed(() => ({
    count: entries.value.length,
    getScrollElement: () => viewport.value,
    getItemKey: (index: number) => entries.value[index].row.sessionRef,
    estimateSize: () => 142,
    overscan: 5,
    initialOffset: initialPosition?.offset ?? 0,
    initialMeasurementsCache: initialPosition?.measurements ?? [],
  })),
);
const items = computed(() => virtual.value.getVirtualItems());
function measure(element: unknown) {
  virtual.value.measureElement(element instanceof HTMLElement ? element : null);
}
function rowStyle(row: AgentSessionRow) {
  const accent = props.projectAccent?.(row.session.workdir);
  return accent ? { "--session-accent": accent } : undefined;
}
// 空 cwd 的会话没有可筛选/可展示的项目身份，不能提供“只看此项目”。
function hasWorkdir(row: AgentSessionRow) {
  return Boolean(normalizeProjectPath(row.session.workdir));
}
onBeforeUnmount(() => {
  emit("position", {
    key: props.positionKey,
    offset: virtual.value.scrollOffset ?? 0,
    measurements: virtual.value.takeSnapshot(),
  });
});
async function copy(value: string, label = "已复制会话目录") {
  try {
    await copyText(value);
    Message.success(label);
  } catch (error) {
    Message.error(error instanceof Error ? error.message : String(error));
  }
}
async function openWorkdir(row: AgentSessionRow) {
  const path = row.session.workdir?.trim();
  if (!path) return;
  try {
    await openLocalDirectory(path);
  } catch (error) {
    Message.error(error instanceof Error ? error.message : String(error));
  }
}
function canOpenDirectory(row: AgentSessionRow) {
  return !isWebHost && row.runtimeScope.kind === "native" && hasWorkdir(row);
}
</script>
<template>
  <div
    ref="viewport"
    class="agent-session-list"
    role="list"
    aria-label="历史会话列表"
  >
    <div
      :style="{ height: `${virtual.getTotalSize()}px`, position: 'relative' }"
    >
      <div
        v-for="item in items"
        :key="String(item.key)"
        :ref="measure"
        :data-index="item.index"
        class="agent-session-virtual-row"
        :style="{ transform: `translateY(${item.start}px)` }"
        role="listitem"
      >
        <h3
          v-if="entries[item.index].heading"
          class="agent-session-day-heading"
          :title="entries[item.index].heading"
        >
          {{ entries[item.index].heading }}
        </h3>
        <article
          class="agent-session-row"
          :class="{
            'is-selected':
              entries[item.index].row.sessionRef === selectedSessionRef,
          }"
          :data-session-ref="entries[item.index].row.sessionRef"
          :data-session-role="entries[item.index].row.role"
          :style="rowStyle(entries[item.index].row)"
        >
          <button
            type="button"
            class="agent-session-select"
            :disabled="
              disabled ||
              (selectionMode && !entries[item.index].row.session.canResume)
            "
            :aria-label="
              selectionMode
                ? `选择会话：${entries[item.index].row.session.title}`
                : undefined
            "
            :aria-pressed="
              selectionMode
                ? entries[item.index].row.sessionRef === selectedSessionRef
                : undefined
            "
            :aria-current="
              !selectionMode &&
              entries[item.index].row.sessionRef === selectedSessionRef
                ? 'true'
                : undefined
            "
            @click="
              selectionMode
                ? emit('select', entries[item.index].row)
                : emit('detail', entries[item.index].row)
            "
          >
            <AgentCliIcon
              :kind="entries[item.index].row.session.cliKind"
              :size="22"
            />
            <div class="agent-session-row-body">
              <div class="agent-session-title-line">
                <strong>{{ entries[item.index].row.session.title }}</strong
                ><time
                  :datetime="
                    entries[item.index].row.session.updatedAt || undefined
                  "
                  :title="
                    sessionTime(entries[item.index].row.session.updatedAt)
                  "
                  >{{
                    sessionTime(entries[item.index].row.session.updatedAt, true)
                  }}</time
                >
              </div>
              <p
                v-if="entries[item.index].row.searchHit"
                class="agent-session-preview is-hit"
              >
                <SessionHighlight
                  :text="entries[item.index].row.searchHit!.snippet"
                  :terms="entries[item.index].row.searchHit!.terms"
                />
              </p>
              <p
                v-else-if="entries[item.index].row.session.preview"
                class="agent-session-preview"
              >
                {{ entries[item.index].row.session.preview }}
              </p>
            </div>
            <span
              v-if="selectionMode"
              class="agent-session-choice"
              aria-hidden="true"
              ><Check
                v-if="entries[item.index].row.sessionRef === selectedSessionRef"
                :size="12"
            /></span>
          </button>
          <div class="agent-session-meta">
            <span>{{ entries[item.index].label }}</span
            ><span
              v-if="hasWorkdir(entries[item.index].row)"
              class="agent-session-project"
              :title="entries[item.index].row.session.workdir"
              ><i
                aria-hidden="true"
                :style="{
                  background:
                    projectAccent?.(
                      entries[item.index].row.session.workdir,
                    ) ?? undefined,
                }"
              />{{ projectName(entries[item.index].row.session.workdir) }}</span
            ><span
              class="agent-session-model"
              :title="sessionModelLabel(entries[item.index].row.session)"
              >{{ sessionModelLabel(entries[item.index].row.session) }}</span
            ><AgentSessionRelation
              :row="entries[item.index].row"
              @parent="emit('parent', $event)"
            /><span
              v-if="entries[item.index].row.activityState === 'active'"
              class="agent-session-activity is-active"
              >活动中</span
            ><span
              v-if="entries[item.index].row.session.archived"
              class="agent-session-archived"
              >已归档</span
            >
          </div>
          <p
            v-if="selectionMode && !entries[item.index].row.session.canResume"
            class="agent-session-unavailable"
          >
            {{ entries[item.index].row.resumeReason || "该会话仅支持查看" }}
          </p>
          <div class="agent-session-row-footer">
            <button
              type="button"
              class="agent-session-workdir"
              :disabled="!entries[item.index].row.session.workdir"
              :title="`复制目录：${entries[item.index].row.session.workdir}`"
              @click="copy(entries[item.index].row.session.workdir)"
            >
              <FolderOpen :size="12" /><span>{{
                entries[item.index].row.session.workdir || "未记录工作目录"
              }}</span>
            </button>
            <div class="agent-session-row-actions">
              <button
                v-if="canOpenDirectory(entries[item.index].row)"
                type="button"
                class="agent-session-quick-icon"
                :disabled="disabled"
                :title="`在文件管理器打开：${entries[item.index].row.session.workdir}`"
                aria-label="在文件管理器打开工作目录"
                @click.stop="openWorkdir(entries[item.index].row)"
              >
                <ExternalLink :size="13" />
              </button>
              <button
                v-if="entries[item.index].row.session.id"
                type="button"
                class="agent-session-quick-icon"
                :disabled="disabled"
                :title="`复制会话 ID：${entries[item.index].row.session.id}`"
                aria-label="复制会话 ID"
                @click.stop="copy(entries[item.index].row.session.id, '已复制会话 ID')"
              >
                <Copy :size="13" />
              </button>
              <a-dropdown v-if="(allowRelocation && entries[item.index].row.projectRelocationAvailable) || (allowWorkspaceFilter && entries[item.index].row.workspaceId && hasWorkdir(entries[item.index].row))" trigger="click" position="br"><button type="button" :disabled="disabled" aria-label="更多会话操作"><MoreHorizontal :size="16" /></button><template #content><a-doption v-if="allowWorkspaceFilter && entries[item.index].row.workspaceId && hasWorkdir(entries[item.index].row)" @click="emit('workspaceFilter', entries[item.index].row.workspaceId)">只看此项目</a-doption><a-doption v-if="allowRelocation && entries[item.index].row.projectRelocationAvailable" :disabled="entries[item.index].row.activityState === 'active'" @click="emit('relocate', entries[item.index].row)">迁移项目会话</a-doption></template></a-dropdown>
              <button
                type="button"
                class="agent-session-detail-button"
                :disabled="disabled"
                :aria-label="`查看会话详情：${entries[item.index].row.session.title}`"
                @click="emit('detail', entries[item.index].row)"
              >
                <FileText :size="14" />查看详情
              </button>
              <button
                v-for="runtime in entries[item.index].terminals"
                :key="runtime.runtimeId"
                type="button"
                :disabled="disabled || activatingId === runtime.runtimeId"
                @click="emit('activate', runtime)"
              >
                <Terminal :size="12" />终端</button
              ><button
                v-if="
                  allowResume &&
                  entries[item.index].row.activityState !== 'active'
                "
                type="button"
                :disabled="
                  disabled ||
                  !entries[item.index].row.session.canResume ||
                  resumeBusy?.(entries[item.index].row.sessionRef)
                "
                :title="entries[item.index].row.resumeReason || '继续会话'"
                @click="emit('resume', entries[item.index].row)"
              >
                <ArrowRight :size="12" />继续
              </button>
            </div>
          </div>
        </article>
      </div>
    </div>
  </div>
</template>
