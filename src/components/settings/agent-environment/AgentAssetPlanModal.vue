<script setup lang="ts">
import type { AgentAssetPlan } from "../../../stores/provider-types";
import ContentChange from "../../ContentChange.vue";
import AgentPlanModalShell from "../../agent-workspace/AgentPlanModalShell.vue";

defineProps<{
  visible: boolean;
  plan: AgentAssetPlan | null;
  preparing: boolean;
  error: string;
  expired: boolean;
  canApply: boolean;
  affectedAssets: { id: string; label: string }[];
  affectedInstallations: { id: string; label: string; path: string | null }[];
}>();
const emit = defineEmits<{ close: []; confirm: []; retry: [] }>();
</script>

<template>
  <AgentPlanModalShell
    :visible="visible"
    :title="plan?.title || '准备资产变更计划'"
    modal-class="surface-modal agent-asset-plan-modal"
    body-class="agent-asset-plan"
    :preparing="preparing"
    preparing-text="正在检查当前配置与原生机制"
    :error="error"
    :expired="expired"
    :expires-at="plan?.expiresAt ?? null"
    :show-retry="Boolean(error || expired)"
    :confirm-label="plan?.action === 'remove' ? '确认卸载' : '确认应用'"
    :confirm-disabled="!canApply"
    :danger="plan?.action === 'remove'"
    @close="emit('close')"
    @retry="emit('retry')"
    @confirm="emit('confirm')"
  >
    <template v-if="plan">
      <p class="agent-asset-detail-note">确认后会再次核对当前配置，并检查{{ plan.action === 'remove' ? '资产是否已从 Agent 卸载' : '更改后的状态' }}。</p>
      <div class="agent-asset-plan-changes"><ContentChange v-for="(change, index) in plan.changes" :key="index" v-bind="change" /></div>
      <section v-if="affectedAssets.length" class="agent-asset-plan-impact"><strong>已知受影响资产 · {{ affectedAssets.length }}</strong><ul><li v-for="asset in affectedAssets" :key="asset.id">{{ asset.label }}</li></ul></section>
      <section v-if="affectedInstallations.length" class="agent-asset-plan-impact"><strong>{{ affectedInstallations.length > 1 ? "共享此配置的安装" : "关联安装" }}</strong><ul><li v-for="installation in affectedInstallations" :key="installation.id">{{ installation.label }}<code v-if="installation.path">{{ installation.path }}</code></li></ul></section>
      <p v-if="plan.reloadEffect" class="agent-asset-detail-note">生效方式：{{ plan.reloadEffect }}</p>
      <p v-if="plan.trustEffect" class="agent-asset-detail-note">信任影响：{{ plan.trustEffect }}</p>
    </template>
  </AgentPlanModalShell>
</template>
