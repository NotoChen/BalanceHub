<script setup lang="ts">
import { IconBook, IconFolder, IconPlayArrow, IconRefresh, IconSettings } from "@arco-design/web-vue/es/icon";
import CardIconButton from "../workspace-card/CardIconButton.vue";
import WorkspaceCardFooter from "../workspace-card/WorkspaceCardFooter.vue";
import WorkspaceCardActionGroup from "../workspace-card/WorkspaceCardActionGroup.vue";

defineProps<{
  label: string; canConfigure: boolean; canLaunch: boolean; showInstallationGuide: boolean; refreshing: boolean;
}>();
const emit = defineEmits<{
  configure: []; installation: []; installationGuide: []; launch: []; refresh: [];
}>();
</script>

<template>
  <WorkspaceCardFooter class="agent-card-footer" :label="`${label} 快捷操作`">
    <WorkspaceCardActionGroup label="Agent 工具">
      <CardIconButton v-if="canConfigure" class="agent-card-labeled-action" tone="configuration" :aria-label="'配置 ' + label" title="打开可视化配置" @click="emit('configure')"><IconSettings aria-hidden="true" /><span>配置</span></CardIconButton>
      <CardIconButton v-if="showInstallationGuide" class="agent-card-labeled-action" tone="configuration" :aria-label="`为 ${label} 指定本机路径`" title="手动指定本机安装路径" @click="emit('installation')"><IconFolder aria-hidden="true" /><span>指定路径</span></CardIconButton>
      <CardIconButton tone="refresh" :title="refreshing ? '正在刷新' : '刷新'" :aria-label="`刷新 ${label}`" :disabled="refreshing" :aria-busy="refreshing || undefined" @click="emit('refresh')"><IconRefresh :class="{ 'agent-card-spinning': refreshing }" aria-hidden="true" /></CardIconButton>
    </WorkspaceCardActionGroup>
    <WorkspaceCardActionGroup label="启动 Agent">
      <CardIconButton v-if="showInstallationGuide" class="agent-card-labeled-action agent-card-launch" tone="launch" :aria-label="`查看 ${label} 官方安装说明`" title="打开官方安装说明" @click="emit('installationGuide')"><IconBook aria-hidden="true" /><span>安装说明</span></CardIconButton>
      <CardIconButton v-else class="agent-card-labeled-action agent-card-launch" tone="launch" :disabled="!canLaunch" :aria-label="`启动 ${label}`" :title="canLaunch ? '选择中转站并启动' : '当前安装没有可用的启动能力'" @click="emit('launch')"><IconPlayArrow aria-hidden="true" /><span>启动</span></CardIconButton>
    </WorkspaceCardActionGroup>
  </WorkspaceCardFooter>
</template>
