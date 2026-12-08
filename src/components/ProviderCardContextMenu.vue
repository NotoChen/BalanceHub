<script setup lang="ts">
import { computed, onBeforeUnmount, watch } from "vue";
import {
  CalendarCheck2,
  Copy,
  KeyRound,
  Layers,
  Pencil,
  Pin,
  PinOff,
  Power,
  Radio,
  RefreshCw,
  RotateCcw,
  Terminal,
} from "@lucide/vue";
import type { Provider } from "../stores/providers";
import { useGatewayStore } from "../stores/gateway";
import { providerCardStatusTone, providerCardTitle } from "../utils/provider-display";
import { providerNeedsCheckIn } from "../utils/provider-actions";

const props = defineProps<{
  menu: { providerId: string; x: number; y: number } | null;
  provider: Provider | null;
  pinned: boolean;
}>();

const emit = defineEmits<{
  close: [];
  refresh: [provider: Provider];
  reauthorize: [provider: Provider];
  checkIn: [provider: Provider];
  togglePin: [provider: Provider];
  openModels: [provider: Provider];
  launchCli: [provider: Provider];
  copyUrl: [provider: Provider];
  edit: [provider: Provider];
  toggle: [provider: Provider];
}>();

const tone = computed(() => (props.provider ? providerCardStatusTone(props.provider) : "healthy"));
const showReauthorize = computed(() =>
  Boolean(props.provider && tone.value === "error" && props.provider.actions.reauthenticate),
);
const showCheckIn = computed(() =>
  Boolean(props.provider && props.provider.runtime.enabled && props.provider.actions.checkIn),
);
const needsCheckIn = computed(() =>
  Boolean(props.provider && providerNeedsCheckIn(props.provider)),
);
const showModels = computed(() =>
  Boolean(
    props.provider &&
    (props.provider.actions.models.canSync ||
      (props.provider.capabilities.availableModels || []).length > 0),
  ),
);
const showLaunchCli = computed(() =>
  Boolean(props.provider && props.provider.actions.temporaryCli && props.provider.runtime.enabled),
);
const gatewayStore = useGatewayStore();
const providerGatewayGroups = computed(() =>
  props.provider ? gatewayStore.providerGroupNames(props.provider.identity.id) : [],
);
const providerGatewayCooldown = computed(() =>
  props.provider ? gatewayStore.providerCooldown(props.provider.identity.id) : null,
);
const canAddToGateway = computed(() =>
  Boolean(props.provider && props.provider.runtime.enabled),
);
const showCopyUrl = computed(() => Boolean(props.provider?.identity.baseUrl?.trim()));

let bound = false;

function onPointerDown(event: PointerEvent) {
  const target = event.target as HTMLElement | null;
  if (target?.closest(".provider-card-context-menu")) return;
  emit("close");
}

function onKeydown(event: KeyboardEvent) {
  if (event.key === "Escape") emit("close");
}

function onDismiss() {
  emit("close");
}

function bind() {
  if (bound) return;
  bound = true;
  window.addEventListener("pointerdown", onPointerDown, true);
  window.addEventListener("keydown", onKeydown, true);
  window.addEventListener("blur", onDismiss);
  window.addEventListener("scroll", onDismiss, true);
}

function unbind() {
  if (!bound) return;
  bound = false;
  window.removeEventListener("pointerdown", onPointerDown, true);
  window.removeEventListener("keydown", onKeydown, true);
  window.removeEventListener("blur", onDismiss);
  window.removeEventListener("scroll", onDismiss, true);
}

watch(
  () => Boolean(props.menu && props.provider),
  (open) => {
    if (open) bind();
    else unbind();
  },
  { immediate: true },
);

onBeforeUnmount(unbind);

function run(fn: (provider: Provider) => void) {
  const current = props.provider;
  emit("close");
  if (current) fn(current);
}
</script>

<template>
  <div
    v-if="menu && provider"
    class="provider-card-context-menu"
    :style="{ left: `${menu.x}px`, top: `${menu.y}px` }"
    role="menu"
    :aria-label="`${providerCardTitle(provider)} 快捷操作`"
    @contextmenu.prevent
  >
    <div class="provider-context-head">
      <span class="provider-context-dot" :class="`is-${tone}`" aria-hidden="true" />
      <strong>{{ providerCardTitle(provider) }}</strong>
    </div>

    <button
      v-if="showReauthorize"
      type="button"
      role="menuitem"
      class="is-danger"
      @click="run((item) => emit('reauthorize', item))"
    >
      <KeyRound :size="14" aria-hidden="true" />修复认证
    </button>

    <button
      v-if="provider.runtime.enabled"
      type="button"
      role="menuitem"
      @click="run((item) => emit('refresh', item))"
    >
      <RefreshCw :size="14" aria-hidden="true" />立即刷新
    </button>

    <button
      v-if="showCheckIn"
      type="button"
      role="menuitem"
      :class="{ 'is-warning': needsCheckIn }"
      @click="run((item) => emit('checkIn', item))"
    >
      <CalendarCheck2 :size="14" aria-hidden="true" />{{ needsCheckIn ? "立即签到" : "重新签到" }}
    </button>

    <button
      type="button"
      role="menuitem"
      @click="run((item) => emit('togglePin', item))"
    >
      <PinOff v-if="pinned" :size="14" aria-hidden="true" />
      <Pin v-else :size="14" aria-hidden="true" />
      {{ pinned ? "取消置顶" : "置顶卡片" }}
    </button>

    <span class="provider-context-sep" aria-hidden="true" />

    <button
      v-if="showModels"
      type="button"
      role="menuitem"
      @click="run((item) => emit('openModels', item))"
    >
      <Layers :size="14" aria-hidden="true" />查看可用模型
    </button>

    <button
      v-if="showLaunchCli"
      type="button"
      role="menuitem"
      @click="run((item) => emit('launchCli', item))"
    >
      <Terminal :size="14" aria-hidden="true" />临时启动 CLI
    </button>

    <button
      v-if="canAddToGateway"
      type="button"
      role="menuitem"
      @click="run((item) => {
        if (providerGatewayGroups.length > 0) gatewayStore.openDrawer('routing');
        else void gatewayStore.addProviderToDefaultGroup(item);
      })"
    >
      <Radio :size="14" aria-hidden="true" />
      {{ providerGatewayGroups.length > 0 ? "管理网关路由组" : "加入本地网关路由组" }}
    </button>

    <button
      v-if="providerGatewayGroups.length > 0 || providerGatewayCooldown"
      type="button"
      role="menuitem"
      @click="run((item) => gatewayStore.openNodeLogs(providerCardTitle(item)))"
    >
      <Radio :size="14" aria-hidden="true" />
      查看该站网关日志
    </button>

    <button
      v-if="providerGatewayCooldown"
      type="button"
      role="menuitem"
      @click="run((item) => void gatewayStore.clearProviderCooldown(item.identity.id))"
    >
      <RotateCcw :size="14" aria-hidden="true" />
      解除网关冷却 ({{ providerGatewayCooldown.remainingSecs }}s)
    </button>

    <button
      v-if="showCopyUrl"
      type="button"
      role="menuitem"
      @click="run((item) => emit('copyUrl', item))"
    >
      <Copy :size="14" aria-hidden="true" />复制站点地址
    </button>

    <span class="provider-context-sep" aria-hidden="true" />

    <button
      type="button"
      role="menuitem"
      @click="run((item) => emit('edit', item))"
    >
      <Pencil :size="14" aria-hidden="true" />编辑配置
    </button>

    <button
      type="button"
      role="menuitem"
      @click="run((item) => emit('toggle', item))"
    >
      <Power :size="14" aria-hidden="true" />{{ provider.runtime.enabled ? "停用卡片" : "启用卡片" }}
    </button>
  </div>
</template>

<style scoped>
.provider-card-context-menu {
  position: fixed;
  z-index: 1400;
  display: flex;
  width: 196px;
  flex-direction: column;
  gap: 2px;
  border: 1px solid var(--glass-border);
  border-radius: 10px;
  padding: 5px;
  background: var(--glass-surface-strong, var(--color-bg-2));
  box-shadow: 0 12px 32px rgba(15, 23, 42, 0.22);
  backdrop-filter: blur(16px);
  color: var(--color-text-1);
  user-select: none;
}

.provider-context-head {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 7px;
  border-bottom: 1px solid var(--color-border-2);
  margin-bottom: 3px;
  padding: 5px 8px 7px;
  font-size: 12px;
}

.provider-context-head strong {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.provider-context-dot {
  width: 7px;
  height: 7px;
  flex: 0 0 7px;
  border-radius: 50%;
  background: rgb(var(--green-6));
}

.provider-context-dot.is-error {
  background: rgb(var(--red-6));
}

.provider-context-dot.is-warning {
  background: rgb(var(--orange-6));
}

.provider-context-dot.is-disabled,
.provider-context-dot.is-pending {
  background: var(--color-text-4);
}

.provider-card-context-menu button {
  display: flex;
  width: 100%;
  align-items: center;
  gap: 8px;
  border: 0;
  border-radius: 6px;
  padding: 7px 9px;
  background: transparent;
  color: var(--color-text-1);
  font: inherit;
  font-size: 12.5px;
  text-align: left;
  cursor: pointer;
  transition: background-color 0.12s ease, color 0.12s ease;
}

.provider-card-context-menu button:hover {
  background: color-mix(in srgb, rgb(var(--arcoblue-6)) 12%, transparent);
  color: rgb(var(--arcoblue-6));
}

.provider-card-context-menu button.is-danger {
  color: rgb(var(--red-6));
  font-weight: 600;
}

.provider-card-context-menu button.is-danger:hover {
  background: color-mix(in srgb, rgb(var(--red-6)) 12%, transparent);
}

.provider-card-context-menu button.is-warning {
  color: rgb(var(--orange-6));
  font-weight: 600;
}

.provider-card-context-menu button.is-warning:hover {
  background: color-mix(in srgb, rgb(var(--orange-6)) 12%, transparent);
}

.provider-context-sep {
  height: 1px;
  margin: 3px 6px;
  background: var(--color-border-2);
}
</style>
