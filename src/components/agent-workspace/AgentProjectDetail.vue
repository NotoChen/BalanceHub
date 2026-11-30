<script setup lang="ts">
import type { CSSProperties } from "vue";
import { computed } from "vue";
import {
  Check,
  ChevronRight,
  Clock3,
  Copy,
  Eye,
  EyeOff,
  Folder,
  MessageSquare,
  Pencil,
  Play,
  RefreshCw,
  TerminalSquare,
  X,
} from "@lucide/vue";
import { Message } from "@arco-design/web-vue";
import type { AgentProject } from "../../stores/agent-project-types";
import type {
  AgentProjectColor,
  AgentProjectPreference,
} from "../../stores/agent-project-preference-types";
import { agentProjectColors } from "../../stores/agent-project-preference-types";
import type { AgentRuntimeSession } from "../../stores/provider-types";
import type { AgentSessionRow } from "../../stores/agent-session-types";
import {
  agentProjectColorHex,
  formatProjectNumber,
  latestResumableSession,
  projectFolderAccent,
  projectActivityTotal,
  projectName,
  projectRelativeTime,
} from "../../utils/agent-project-display";
import { fullAgentCliLabel } from "../../utils/cli-environment";
import { sessionTime } from "../../utils/agent-session-display";
import AgentCliIcon from "../AgentCliIcon.vue";
import AgentProjectActivity from "./AgentProjectActivity.vue";

const props = withDefaults(
  defineProps<{
    visible: boolean;
    project: AgentProject | null;
    preference: AgentProjectPreference;
    runningSessions: AgentRuntimeSession[];
    rows: AgentSessionRow[];
    sessionsLoading: boolean;
    sessionsError: string;
    hasMore: boolean;
    loadingMore: boolean;
    now: number;
    activatingId?: string | null;
  }>(),
  { activatingId: null },
);
const emit = defineEmits<{
  close: [];
  resume: [row: AgentSessionRow];
  resumeLatest: [];
  openSessions: [];
  setHidden: [hidden: boolean];
  setColor: [color: AgentProjectColor | null];
  editNote: [];
  activateRuntime: [session: AgentRuntimeSession];
  loadMore: [];
  refreshSessions: [];
}>();

const name = computed(() =>
  props.project ? projectName(props.project.path) : "项目",
);
const accentStyle = computed<CSSProperties>(() =>
  props.project
    ? ({
        "--agent-project-accent": projectFolderAccent(
          props.project,
          props.preference,
        ),
      } as CSSProperties)
    : {},
);
const activityTotal = computed(() =>
  props.project
    ? projectActivityTotal(props.project.activity, 12, new Date(props.now))
    : 0,
);
const latest = computed(() => latestResumableSession(props.rows));
const terminalSession = computed(
  () =>
    props.runningSessions.find((session) => session.actions.canActivateTerminal) ??
    null,
);
const note = computed(() => props.preference.note.trim());
const lastLabel = computed(() =>
  props.project
    ? projectRelativeTime(props.project.lastActivity, props.now)
    : "无时间记录",
);
const runningLabel = computed(() =>
  props.runningSessions.some((session) => session.state === "busy")
    ? "正在运行"
    : "运行中",
);

function resumeLatest() {
  if (latest.value) emit("resume", latest.value);
  else emit("resumeLatest");
}

function primaryAction() {
  if (terminalSession.value) {
    emit("activateRuntime", terminalSession.value);
    return;
  }
  resumeLatest();
}

function copyPath() {
  if (!props.project) return;
  const clipboard = navigator.clipboard;
  if (!clipboard) {
    Message.error("当前环境不支持复制路径");
    return;
  }
  void clipboard
    .writeText(props.project.path)
    .then(() => Message.success("已复制项目路径"))
    .catch((error) =>
      Message.error(error instanceof Error ? error.message : String(error)),
    );
}

function toggleColor(color: AgentProjectColor) {
  emit("setColor", props.preference.color === color ? null : color);
}

function rowRunning(row: AgentSessionRow) {
  return row.runtimeIds.length > 0;
}
</script>

<template>
  <a-modal
    :visible="visible"
    :footer="false"
    :width="'min(980px, calc(100vw - 32px))'"
    modal-class="agent-project-open-modal"
    :mask-style="{ backdropFilter: 'blur(16px) saturate(1.15)' }"
    esc-to-close
    mask-closable
    unmount-on-close
    @cancel="emit('close')"
  >
    <div v-if="project" class="agent-project-open" :style="accentStyle">
      <header class="agent-project-open-tab">
        <span class="agent-project-open-tab-name">{{ name }}</span>
        <span class="agent-project-open-tab-meta">最后活动 · {{ lastLabel }}</span>
        <button
          type="button"
          class="agent-project-open-close"
          aria-label="关闭项目详情"
          @click="emit('close')"
        >
          <X :size="16" />
        </button>
      </header>

      <div class="agent-project-open-body">
        <div class="agent-project-open-paper">
          <header class="agent-project-paper-head">
            <span class="agent-project-paper-glyph" aria-hidden="true">
              <Folder :size="26" fill="currentColor" :stroke-width="0.9" />
            </span>
            <div class="agent-project-paper-ident">
              <h3>{{ name }}</h3>
              <button type="button" class="agent-project-paper-path" title="复制项目路径" @click="copyPath">
                <span>{{ project.path }}</span>
                <Copy :size="12" />
              </button>
            </div>
            <div class="agent-project-paper-actions">
              <a-tooltip :content="preference.hidden ? '取消隐藏' : '隐藏项目'">
                <button type="button" class="agent-project-paper-icon" @click="emit('setHidden', !preference.hidden)">
                  <Eye v-if="preference.hidden" :size="16" />
                  <EyeOff v-else :size="16" />
                </button>
              </a-tooltip>
              <a-button type="primary" class="agent-project-paper-primary" @click="primaryAction">
                <template #icon>
                  <TerminalSquare v-if="terminalSession" :size="14" />
                  <Play v-else :size="14" />
                </template>
                {{ terminalSession ? "打开终端" : "继续最近会话" }}
              </a-button>
              <a-button @click="emit('openSessions')">
                全部会话<ChevronRight :size="13" />
              </a-button>
            </div>
          </header>

          <div class="agent-project-paper-organize">
            <div class="agent-project-paper-colors" role="group" aria-label="项目颜色">
              <button
                v-for="color in agentProjectColors"
                :key="color.value"
                type="button"
                class="agent-project-color-swatch is-small"
                :class="{ 'is-active': preference.color === color.value }"
                :style="{ '--swatch-color': agentProjectColorHex[color.value] }"
                :aria-label="`${color.label}色`"
                :aria-pressed="preference.color === color.value"
                :title="`${color.label}色`"
                @click="toggleColor(color.value)"
              >
                <Check v-if="preference.color === color.value" :size="10" />
              </button>
              <button
                v-if="preference.color"
                type="button"
                class="agent-project-color-clear is-small"
                aria-label="恢复默认颜色"
                title="恢复默认颜色"
                @click="emit('setColor', null)"
              >
                <X :size="10" />
              </button>
            </div>
            <button type="button" class="agent-project-paper-note" @click="emit('editNote')">
              <Pencil :size="12" />
              <span v-if="note">{{ note }}</span>
              <span v-else class="is-empty">添加备注</span>
            </button>
          </div>

          <section class="agent-project-paper-stats">
            <div>
              <span>全部会话</span>
              <strong>{{ formatProjectNumber(project.sessions) }}</strong>
              <small v-if="project.undatedSessions">{{ project.undatedSessions }} 个缺少时间</small>
              <small v-else>原生会话累计</small>
            </div>
            <div>
              <span>近 12 个月</span>
              <strong>{{ formatProjectNumber(activityTotal) }}</strong>
              <small>按月统计会话</small>
            </div>
          </section>

          <div class="agent-project-paper-grid">
            <div class="agent-project-paper-column">
              <section class="agent-project-paper-section is-activity">
                <header>
                  <h4>活动</h4>
                  <span><Clock3 :size="12" />{{ activityTotal }} 个会话</span>
                </header>
                <AgentProjectActivity :activity="project.activity" :now="new Date(now)" />
              </section>

              <section v-if="project.agents.length" class="agent-project-paper-section">
                <header>
                  <h4>协作 Agent</h4>
                  <span>按会话数排序</span>
                </header>
                <ul class="agent-project-paper-list">
                  <li v-for="agent in project.agents" :key="agent.cliKind">
                    <AgentCliIcon :kind="agent.cliKind" :size="16" />
                    <span>{{ fullAgentCliLabel(agent.cliKind) }}</span>
                    <em>{{ agent.sessions }}</em>
                    <small>{{ projectRelativeTime(agent.lastActivity, now) }}</small>
                  </li>
                </ul>
              </section>

              <section class="agent-project-paper-section">
                <header>
                  <h4>启动账号</h4>
                  <span>{{ project.accounts.length ? "BalanceHub 启动记录" : "没有归属记录" }}</span>
                </header>
                <ul v-if="project.accounts.length" class="agent-project-paper-list">
                  <li v-for="account in project.accounts" :key="`${account.providerId}:${account.accountLabel}:${account.cliKind}`">
                    <AgentCliIcon :kind="account.cliKind" :size="16" />
                    <span>{{ account.providerName || account.providerId }}</span>
                    <em>{{ account.accountLabel || "未命名账号" }}</em>
                    <small>{{ account.sessions }} 个会话</small>
                  </li>
                </ul>
                <p v-else class="agent-project-paper-empty">会话不是通过 BalanceHub 启动，或启动记录已超出保留时间。</p>
              </section>
            </div>

            <div class="agent-project-paper-column">
              <section v-if="runningSessions.length" class="agent-project-paper-section is-running">
                <header>
                  <h4><i class="agent-project-live-dot" aria-hidden="true" />运行中</h4>
                  <span>{{ runningLabel }} · {{ runningSessions.length }} 个会话</span>
                </header>
                <ul class="agent-project-runtime-list">
                  <li v-for="session in runningSessions" :key="session.runtimeId">
                    <span class="agent-project-runtime-state" :class="`is-${session.state}`" />
                    <div>
                      <strong>{{ session.title || name }}</strong>
                      <small>{{ fullAgentCliLabel(session.agentKind) }} · {{ session.model || "模型未记录" }}</small>
                    </div>
                    <a-button
                      v-if="session.actions.canActivateTerminal"
                      size="mini"
                      :loading="activatingId === session.runtimeId"
                      @click="emit('activateRuntime', session)"
                    >
                      切回终端
                    </a-button>
                  </li>
                </ul>
              </section>

              <section class="agent-project-paper-section is-sessions">
                <header>
                  <h4>最近会话</h4>
                  <button type="button" class="agent-project-text-action" :disabled="sessionsLoading" @click="emit('refreshSessions')">
                    <RefreshCw :size="12" />刷新
                  </button>
                </header>
                <p v-if="sessionsError" class="agent-project-error" role="alert">{{ sessionsError }}</p>
                <div v-if="sessionsLoading && !rows.length" class="agent-project-detail-loading">
                  <span class="agent-project-spinner" />正在读取会话…
                </div>
                <ul v-else-if="rows.length" class="agent-project-paper-sessions">
                  <li v-for="row in rows" :key="row.sessionRef">
                    <span class="agent-project-session-icon"><AgentCliIcon :kind="row.session.cliKind" :size="15" /></span>
                    <div class="agent-project-session-main">
                      <strong :title="row.session.title">{{ row.session.title || "未命名会话" }}</strong>
                      <span>
                        {{ sessionTime(row.session.updatedAt) }}
                        <template v-if="row.session.model"> · {{ row.session.model }}</template>
                        <template v-if="row.role !== 'main'"> · {{ row.role === "subagent" ? "子会话" : "角色未知" }}</template>
                        <template v-if="rowRunning(row)"> · 运行中</template>
                      </span>
                    </div>
                    <a-tooltip :content="row.session.canResume ? '继续这个会话' : row.resumeReason || '该会话不可继续'">
                      <a-button
                        size="mini"
                        :disabled="!row.session.canResume"
                        @click="emit('resume', row)"
                      >
                        继续
                      </a-button>
                    </a-tooltip>
                  </li>
                </ul>
                <p v-else class="agent-project-paper-empty">没有读取到该项目下的原生会话。</p>
                <div v-if="hasMore" class="agent-project-detail-more">
                  <a-button size="small" :loading="loadingMore" :disabled="sessionsLoading" @click="emit('loadMore')">继续加载</a-button>
                </div>
                <button type="button" class="agent-project-paper-all" @click="emit('openSessions')">
                  <MessageSquare :size="14" />在会话页查看全部<ChevronRight :size="13" />
                </button>
              </section>
            </div>
          </div>
        </div>
      </div>
    </div>
  </a-modal>
</template>
