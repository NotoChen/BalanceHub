<script setup lang="ts">
import { computed, ref, type CSSProperties } from "vue";
import { Check } from "@lucide/vue";
import type { AgentCliKind, Provider, ProviderApiKeyOption } from "../stores/providers";
import type { ProviderCardTone } from "../utils/provider-display";
import type { ProviderAppImportTarget } from "../stores/provider-types";
import ManagedProviderHeader from "./provider-card/ManagedProviderHeader.vue";
import ManagedProviderBody from "./provider-card/ManagedProviderBody.vue";
import ProviderCardHeader from "./provider-card/ProviderCardHeader.vue";
import ProviderCardBody from "./provider-card/ProviderCardBody.vue";
import ProviderCardActions from "./provider-card/ProviderCardActions.vue";
import ProviderCardCliOrbits from "./provider-card/ProviderCardCliOrbits.vue";
import WorkspaceCard from "./workspace-card/WorkspaceCard.vue";
import type { ProviderCardCliOrbitSpec } from "../utils/provider-card-cli-orbit";
import type { LivenessSettings } from "../utils/provider-liveness";
import { providerCardScopeNoun, providerCardTitle } from "../utils/provider-display";

const props = withDefaults(
  defineProps<{
    provider: Provider;
    /// 测活线的目标解析需要全局设置；看板会统一传入。
    settings?: LivenessSettings;
    tone: ProviderCardTone;
    title?: string;
    interactive?: boolean;
    placeholder?: boolean;
    dragOver?: boolean;
    dragging?: boolean;
    dragStyle?: CSSProperties;
    showLivenessTimeline?: boolean;
    cliOrbits?: readonly ProviderCardCliOrbitSpec[];
    activeCliCounts?: Partial<Record<AgentCliKind, number>>;
    switchingCliKind?: AgentCliKind | null;
    cliConfigSwitching?: boolean;
    probingCapabilities?: boolean;
    checkingIn?: boolean;
    /// 全局刷新正在进行，这张卡还没有轮到自己；卡片状态标写「排队中」。
    refreshQueued?: boolean;
    pinned?: boolean;
    batchMode?: boolean;
    selected?: boolean;
    ariaHidden?: boolean;
    list?: boolean;
  }>(),
  {
    title: "",
    interactive: true,
    placeholder: false,
    dragOver: false,
    dragging: false,
    dragStyle: undefined,
    showLivenessTimeline: false,
    cliOrbits: () => [],
    activeCliCounts: () => ({}),
    switchingCliKind: null,
    cliConfigSwitching: false,
    probingCapabilities: false,
    checkingIn: false,
    refreshQueued: false,
    pinned: false,
    batchMode: false,
    selected: false,
    ariaHidden: false,
    list: false,
  },
);

const emit = defineEmits<{
  click: [provider: Provider, event: MouseEvent];
  pointerdown: [provider: Provider, event: PointerEvent];
  enter: [provider: Provider, event: KeyboardEvent];
  contextMenu: [provider: Provider, event: MouseEvent];
  togglePin: [provider: Provider];
  openCliInstances: [provider: Provider, cliKind: AgentCliKind];
  switchCliConfig: [provider: Provider, cliKind: AgentCliKind];
  probeCapabilities: [provider: Provider];
  openApiKeyManager: [provider: Provider];
  selectApiKey: [provider: Provider, option: ProviderApiKeyOption];
  openAvailableModels: [provider: Provider];
  openUsage: [provider: Provider];
  openRequestLogs: [provider: Provider];
  openPasswordChange: [provider: Provider];
  openAccountProfile: [provider: Provider];
  openLivenessDetails: [provider: Provider];
  openCheckInRecords: [provider: Provider];
  addProviderToApp: [provider: Provider, target: ProviderAppImportTarget];
  launchTemporaryCli: [provider: Provider];
  reauthorizeCard: [provider: Provider];
  copyUrl: [provider: Provider];
  copyInvite: [provider: Provider];
  copySecret: [provider: Provider, field: "apiKey" | "accessToken" | "sessionCookie"];
  edit: [provider: Provider];
  toggle: [provider: Provider];
  refresh: [provider: Provider];
  checkIn: [provider: Provider];
  remove: [provider: Provider];
  interaction: [active: boolean];
}>();

const managed = computed(() => props.provider.actions.oauthAccount);
const managedAccent = computed(() => {
  const vendor = props.provider.auth.oauth?.vendor;
  return vendor ? `provider-card-vendor-${vendor}` : "";
});
const isApiKeyAuth = computed(() => props.provider.auth.mode === "apiKey");
const isGenericApi = computed(() => props.provider.identity.protocol === "api");
/// 卡片在无障碍树里的自我介绍走和底栏、菜单同一份称呼：中转站 / 账号 / 网关。
const noun = computed(() => providerCardScopeNoun(props.provider));
const interactionActive = ref(false);

const actionListeners = {
  switchCliConfig: (provider: Provider, cliKind: AgentCliKind) =>
    emit("switchCliConfig", provider, cliKind),
  probeCapabilities: (provider: Provider) => emit("probeCapabilities", provider),
  openApiKeyManager: (provider: Provider) => emit("openApiKeyManager", provider),
  openAvailableModels: (provider: Provider) => emit("openAvailableModels", provider),
  openUsage: (provider: Provider) => emit("openUsage", provider),
  openRequestLogs: (provider: Provider) => emit("openRequestLogs", provider),
  openPasswordChange: (provider: Provider) => emit("openPasswordChange", provider),
  openAccountProfile: (provider: Provider) => emit("openAccountProfile", provider),
  openLivenessDetails: (provider: Provider) => emit("openLivenessDetails", provider),
  openCheckInRecords: (provider: Provider) => emit("openCheckInRecords", provider),
  addProviderToApp: (provider: Provider, target: ProviderAppImportTarget) =>
    emit("addProviderToApp", provider, target),
  launchTemporaryCli: (provider: Provider) => emit("launchTemporaryCli", provider),
  reauthorizeCard: (provider: Provider) =>
    emit("reauthorizeCard", provider),
  copyUrl: (provider: Provider) => emit("copyUrl", provider),
  copyInvite: (provider: Provider) => emit("copyInvite", provider),
  copySecret: (
    provider: Provider,
    field: "apiKey" | "accessToken" | "sessionCookie",
  ) => emit("copySecret", provider, field),
  edit: (provider: Provider) => emit("edit", provider),
  toggle: (provider: Provider) => emit("toggle", provider),
  refresh: (provider: Provider) => emit("refresh", provider),
  checkIn: (provider: Provider) => emit("checkIn", provider),
  remove: (provider: Provider) => emit("remove", provider),
  interaction: (active: boolean) => {
    interactionActive.value = active;
    emit("interaction", active);
  },
};

function handleClick(event: MouseEvent) {
  if (!props.interactive) return;
  emit("click", props.provider, event);
}

function handleClickCapture(event: MouseEvent) {
  if (!props.interactive || !props.batchMode) return;
  event.preventDefault();
  event.stopPropagation();
  emit("click", props.provider, event);
}

function handlePointerDown(event: PointerEvent) {
  if (props.interactive && !props.batchMode) {
    emit("pointerdown", props.provider, event);
  }
}

function handleEnter(event: KeyboardEvent) {
  if (props.interactive && event.target === event.currentTarget) {
    emit("enter", props.provider, event);
  }
}

function forwardOpenCliInstances(provider: Provider, cliKind: AgentCliKind) {
  emit("openCliInstances", provider, cliKind);
}
</script>

<template>
  <WorkspaceCard
    :data-provider-id="provider.identity.id"
    class="provider-card"
    :class="[
      `provider-card-${tone}`,
      {
        'provider-card-disabled': tone === 'disabled',
        'provider-card-placeholder': placeholder,
        'provider-card-drag-over': dragOver,
        'provider-card-dragging': dragging,
        'provider-card-api-key': isApiKeyAuth,
        'provider-card-generic-api': isGenericApi,
        'provider-card-managed': managed,
        'provider-card-has-cli-orbits': cliOrbits.length > 0,
        'provider-card-batch-mode': batchMode,
        'provider-card-batch-selected': batchMode && selected,
        'workspace-card-list': list,
      },
      managedAccent,
    ]"
    :fixed-height="!list && !showLivenessTimeline"
    :interacting="interactionActive"
    :role="interactive ? 'group' : undefined"
    :aria-hidden="ariaHidden || undefined"
    :aria-label="interactive ? `${providerCardTitle(provider)} ${noun}卡片${provider.runtime.enabled ? '' : '，已停用'}` : undefined"
    :tabindex="interactive ? 0 : undefined"
    :title="title"
    :style="dragStyle"
    @click.capture="handleClickCapture"
    @click="handleClick"
    @contextmenu.prevent.stop="interactive && !batchMode && emit('contextMenu', provider, $event)"
    @dragstart.prevent
    @pointerdown="handlePointerDown"
    @keydown.enter="handleEnter"
  >
    <template #decoration>
      <span
        v-if="batchMode"
        class="provider-card-batch-check"
        :class="{ 'is-checked': selected }"
        aria-hidden="true"
      >
        <Check v-if="selected" :size="12" :stroke-width="2.8" />
      </span>
      <ProviderCardCliOrbits :orbits="cliOrbits" />
    </template>
    <template #header>
      <ManagedProviderHeader
        v-if="managed"
        :provider="provider"
        :tone="tone"
        :interactive="interactive"
        :active-cli-counts="activeCliCounts"
        :pinned="pinned"
        @open-cli-instances="forwardOpenCliInstances"
        @toggle-pin="emit('togglePin', $event)"
      />
      <ProviderCardHeader
        v-else
        :provider="provider"
        :tone="tone"
        :interactive="interactive"
        :active-cli-counts="activeCliCounts"
        :list="list"
        :refresh-queued="refreshQueued"
        :pinned="pinned"
        @open-cli-instances="forwardOpenCliInstances"
        @copy-api-key="emit('copySecret', $event, 'apiKey')"
        @manage-api-keys="emit('openApiKeyManager', $event)"
        @select-api-key="(provider, option) => emit('selectApiKey', provider, option)"
        @toggle-pin="emit('togglePin', $event)"
        @repair-auth="emit('openApiKeyManager', $event)"
      />
    </template>
    <ManagedProviderBody v-if="managed" :provider="provider" :interactive="interactive" :list="list" @details="emit('edit', provider)" @models="emit('openAvailableModels', provider)" />
    <ProviderCardBody
      v-else
      :provider="provider"
      :settings="settings"
      :show-liveness-timeline="showLivenessTimeline"
      :interactive="interactive"
      :list="list"
      @models="emit('openAvailableModels', provider)"
    />
    <ProviderCardActions
      :provider="provider"
      :interactive="interactive"
      :switching-cli-kind="switchingCliKind"
      :cli-config-switching="cliConfigSwitching"
      :probing-capabilities="probingCapabilities"
      :checking-in="checkingIn"
      v-on="actionListeners"
    />
  </WorkspaceCard>
</template>

<style scoped>
.provider-card-batch-mode {
  cursor: pointer;
  user-select: none;
}

.provider-card-batch-selected {
  box-shadow: 0 0 0 2px var(--accent-primary, #3b82f6) !important;
}

.provider-card-batch-check {
  position: absolute;
  top: 10px;
  left: 10px;
  z-index: 4;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  border-radius: 6px;
  border: 1.5px solid var(--border-strong, rgba(148, 163, 184, 0.55));
  background: var(--bg-surface, #ffffff);
  color: #ffffff;
  transition: background 0.14s ease, border-color 0.14s ease, transform 0.14s ease;
}

.provider-card-batch-check.is-checked {
  border-color: var(--accent-primary, #3b82f6);
  background: var(--accent-primary, #3b82f6);
  transform: scale(1.04);
}
</style>
