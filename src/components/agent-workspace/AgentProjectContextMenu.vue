<script setup lang="ts">
import { onBeforeUnmount, watch } from "vue";
import { Message } from "@arco-design/web-vue";
import { Check, Copy, ExternalLink, EyeOff, Folder, FolderOpen, MessageSquare, Play, Radio, Terminal } from "@lucide/vue";
import { openLocalDirectory } from "../../api/app";
import { isWebHost } from "../../api/transport";
import type { AgentProject } from "../../stores/agent-project-types";
import { agentProjectColors, type AgentProjectColor } from "../../stores/agent-project-preference-types";
import { agentProjectColorHex, projectName } from "../../utils/agent-project-display";
import { copyText } from "../../composables/useClipboard";

const props = defineProps<{
  menu: { path: string; x: number; y: number } | null;
  project: AgentProject | null;
  color: AgentProjectColor | null;
  hidden: boolean;
  canLaunch?: boolean;
}>();

const emit = defineEmits<{
  close: [];
  resume: [project: AgentProject];
  launch: [project: AgentProject];
  launchGateway: [project: AgentProject];
  details: [project: AgentProject];
  sessions: [project: AgentProject];
  setColor: [project: AgentProject, color: AgentProjectColor];
  toggleHidden: [project: AgentProject, hidden: boolean];
}>();

let bound = false;

function onPointerDown(event: PointerEvent) {
  const target = event.target as HTMLElement | null;
  if (target?.closest(".agent-project-context")) return;
  emit("close");
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === "Escape") emit("close");
}

function onBlur() {
  emit("close");
}

function bind() {
  if (bound) return;
  bound = true;
  globalThis.addEventListener("pointerdown", onPointerDown, true);
  globalThis.addEventListener("keydown", onKeydown, true);
  globalThis.addEventListener("blur", onBlur);
}

function unbind() {
  if (!bound) return;
  bound = false;
  globalThis.removeEventListener("pointerdown", onPointerDown, true);
  globalThis.removeEventListener("keydown", onKeydown, true);
  globalThis.removeEventListener("blur", onBlur);
}

watch(
  () => Boolean(props.menu && props.project),
  (open) => {
    if (open) bind();
    else unbind();
  },
  { immediate: true },
);

onBeforeUnmount(unbind);

async function copyPath() {
  const project = props.project;
  emit("close");
  if (!project) return;
  try {
    await copyText(project.path);
    Message.success("已复制项目路径");
  } catch (error) {
    Message.error(error instanceof Error ? error.message : String(error));
  }
}

function pickResume() {
  const project = props.project;
  emit("close");
  if (project) emit("resume", project);
}

function pickDetails() {
  const project = props.project;
  emit("close");
  if (project) emit("details", project);
}

function pickSessions() {
  const project = props.project;
  emit("close");
  if (project) emit("sessions", project);
}

function pickColor(next: AgentProjectColor) {
  const project = props.project;
  emit("close");
  if (project) emit("setColor", project, next);
}

function pickHide() {
  const project = props.project;
  emit("close");
  if (project) emit("toggleHidden", project, !props.hidden);
}

function pickLaunch() {
  const project = props.project;
  emit("close");
  if (project) emit("launch", project);
}

function pickLaunchGateway() {
  const project = props.project;
  emit("close");
  if (project) emit("launchGateway", project);
}

async function openInFileManager() {
  const project = props.project;
  emit("close");
  if (!project) return;
  try {
    await openLocalDirectory(project.path);
  } catch (error) {
    Message.error(error instanceof Error ? error.message : String(error));
  }
}
</script>

<template>
  <div
    v-if="menu && project"
    class="agent-project-context"
    :style="{ left: `${menu.x}px`, top: `${menu.y}px` }"
    role="menu"
    aria-label="项目操作"
    @contextmenu.prevent
  >
    <div class="agent-project-context-head">
      <span class="agent-project-context-kind" aria-hidden="true">
        <Folder :size="13" fill="currentColor" :stroke-width="0.9" />
      </span>
      <strong>{{ projectName(project.path) }}</strong>
    </div>
    <button type="button" role="menuitem" @click="pickResume">
      <Play :size="14" />继续最近会话
    </button>
    <button v-if="canLaunch" type="button" role="menuitem" @click="pickLaunch">
      <Terminal :size="14" />新会话一键开工
    </button>
    <button type="button" role="menuitem" @click="pickLaunchGateway">
      <Radio :size="14" />通过本地网关开工
    </button>
    <button type="button" role="menuitem" @click="pickDetails">
      <FolderOpen :size="14" />打开项目详情
    </button>
    <button type="button" role="menuitem" @click="pickSessions">
      <MessageSquare :size="14" />在会话页查看
    </button>
    <button v-if="!isWebHost" type="button" role="menuitem" @click="openInFileManager">
      <ExternalLink :size="14" />在文件管理器打开
    </button>
    <button type="button" role="menuitem" @click="copyPath">
      <Copy :size="14" />复制项目路径
    </button>
    <div class="agent-project-context-colors">
      <span>颜色</span>
      <div class="agent-project-context-swatches">
        <button
          v-for="item in agentProjectColors"
          :key="item.value"
          type="button"
          class="agent-project-context-swatch"
          :class="{ 'is-active': color === item.value }"
          :style="{ '--swatch-color': agentProjectColorHex[item.value] }"
          :aria-label="`${item.label}色`"
          :title="`${item.label}色`"
          @click="pickColor(item.value)"
        >
          <Check v-if="color === item.value" :size="9" />
        </button>
      </div>
    </div>
    <span class="agent-project-context-sep" aria-hidden="true" />
    <button type="button" role="menuitem" @click="pickHide">
      <EyeOff :size="14" />{{ hidden ? "取消隐藏" : "隐藏项目" }}
    </button>
  </div>
</template>
