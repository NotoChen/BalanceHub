<script setup lang="ts">
import { computed } from "vue";
import { IconLoading } from "@arco-design/web-vue/es/icon";

const props = withDefaults(
  defineProps<{
    visible: boolean;
    title: string;
    width?: string | number;
    modalClass?: string;
    bodyClass?: string;
    preparing?: boolean;
    preparingText?: string;
    error?: string;
    expired?: boolean;
    expiredText?: string;
    expiresAt?: string | null;
    cancelLabel?: string;
    retryLabel?: string;
    showRetry?: boolean;
    retryPrimary?: boolean;
    retryDisabled?: boolean;
    confirmLabel?: string;
    showConfirm?: boolean;
    confirmDisabled?: boolean;
    danger?: boolean;
  }>(),
  {
    width: "min(960px, calc(100vw - 32px))",
    modalClass: "surface-modal agent-workspace-modal",
    bodyClass: "agent-plan-shell-body",
    preparing: false,
    preparingText: "正在核对当前配置…",
    error: "",
    expired: false,
    expiredText: "计划已过期，请重新预览。",
    expiresAt: null,
    cancelLabel: "取消",
    retryLabel: "重新预览",
    showRetry: false,
    retryPrimary: false,
    retryDisabled: false,
    confirmLabel: "确认应用",
    showConfirm: true,
    confirmDisabled: false,
    danger: false,
  },
);

const emit = defineEmits<{
  close: [];
  retry: [];
  confirm: [];
}>();

const expiryTimeLabel = computed(() => {
  if (!props.expiresAt) return "";
  const time = new Date(props.expiresAt);
  return Number.isNaN(time.getTime()) ? "" : time.toLocaleTimeString();
});
</script>

<template>
  <a-modal
    :visible="visible"
    :width="width"
    :modal-class="modalClass"
    title-align="start"
    closable
    mask-closable
    esc-to-close
    unmount-on-close
    :footer="false"
    @update:visible="(value: boolean) => !value && emit('close')"
  >
    <template #title>{{ title }}</template>
    <div :class="bodyClass">
      <p v-if="preparing && preparingText" class="agent-plan-shell-status" role="status">
        <IconLoading class="agent-version-loading" />
        <span>{{ preparingText }}</span>
      </p>
      <div v-if="error" class="agent-workspace-error" role="alert">
        <span>{{ error }}</span>
        <a-button v-if="showRetry" size="mini" type="text" :loading="preparing" @click="emit('retry')">
          {{ retryLabel }}
        </a-button>
      </div>
      <slot />
      <p v-if="expired" class="agent-workspace-error" role="status">{{ expiredText }}</p>
      <p v-else-if="expiryTimeLabel" class="agent-plan-shell-expiry">有效至 {{ expiryTimeLabel }}</p>
      <footer class="agent-plan-shell-footer">
        <slot name="footer-extra" />
        <a-button @click="emit('close')">{{ cancelLabel }}</a-button>
        <a-button
          v-if="showRetry"
          :type="retryPrimary ? 'primary' : 'secondary'"
          :loading="preparing"
          :disabled="retryDisabled"
          @click="emit('retry')"
        >
          {{ retryLabel }}
        </a-button>
        <a-button
          v-if="showConfirm"
          type="primary"
          :status="danger ? 'danger' : 'normal'"
          :disabled="confirmDisabled"
          @click="emit('confirm')"
        >
          {{ confirmLabel }}
        </a-button>
      </footer>
    </div>
  </a-modal>
</template>

<style scoped>
.agent-plan-shell-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.agent-plan-shell-status {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  margin: 0;
  color: var(--color-text-2);
  font-size: 13px;
}
.agent-plan-shell-expiry {
  margin: 0;
  color: var(--color-text-3);
  font-size: 12px;
}
.agent-plan-shell-footer {
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  align-items: center;
  gap: 10px;
  padding-top: 8px;
}
</style>
