<script setup lang="ts">
import { computed, inject, ref, useId, watch } from "vue";
import { Message } from "@arco-design/web-vue";
import { LOGIN_ACCOUNTS_CONTEXT } from "../../composables/useLoginAccounts";
import { PROVIDER_CREDENTIALS_CONTEXT } from "../../composables/useProviderCredentials";
import { IconCheckCircle, IconCode, IconLock, IconUser } from "@arco-design/web-vue/es/icon";
import type {
  AuthMode,
  Provider,
  ProviderAuthFieldDescriptor,
  ProviderInput,
  ProviderProtocolDescriptor,
} from "../../stores/providers";
import type { ApiKeyManagerOperation } from "../../composables/useApiKeyManager";
import { providerProtocolDescriptor } from "../../utils/provider-protocol";
import { missingCredentialRequirements } from "../../composables/provider-credential-rules";
import ProviderAuthIcon from "../ProviderAuthIcon.vue";
import ProviderCredentialFields from "./ProviderCredentialFields.vue";
import ProviderApiKeyVault from "./ProviderApiKeyVault.vue";
import { supportsCommand } from "../../composables/useHostCapabilities";
import { applyCurlAuthToDraft, parseCurlAuthImport } from "../../utils/curl-auth-import";
import "../../styles/modules/surfaces/provider-auth.css";

const loginAccounts = inject(LOGIN_ACCOUNTS_CONTEXT);
/// 浏览器登录需要本机浏览器组件；没有它的宿主不展示这条入口。
const browserLoginAvailable = computed(() => supportsCommand("start_provider_browser_login"));
const showBrowserLogin = computed(
  () => Boolean(currentProtocol.value?.browserLoginSupported) && browserLoginAvailable.value,
);
const providerCredentials = inject(PROVIDER_CREDENTIALS_CONTEXT);
const authGroupName = useId();

const props = defineProps<{
  draft: ProviderInput;
  disabled?: boolean;
  startingBrowserLogin: boolean;
  providerProtocols: ProviderProtocolDescriptor[];
  apiKeyOptions: ProviderInput["auth"]["apiKeyOptions"];
  apiKeyRemoteManaged: boolean;
  apiKeyManagerProvider: Provider | null;
  apiKeyManagerOperation: ApiKeyManagerOperation | null;
  apiKeyAddVisible: boolean;
  apiKeyAddRemark: string;
  apiKeyAddValue: string;
  apiKeyRemarkVisible: boolean;
  apiKeyRemarkValue: string;
  apiKeyRemarkTarget: ProviderInput["auth"]["apiKeyOptions"][number] | null;
}>();

const emit = defineEmits<{
  "copy-api-key": [];
  "login-and-import": [];
  "update:api-key-add-visible": [visible: boolean];
  "update:api-key-add-remark": [remark: string];
  "update:api-key-add-value": [value: string];
  "update:api-key-remark-visible": [visible: boolean];
  "update:api-key-remark-value": [remark: string];
  "sync-remote-api-keys": [];
  "open-api-key-create-editor": [];
  "open-api-key-settings-editor": [option: ProviderInput["auth"]["apiKeyOptions"][number]];
  "open-api-key-add-panel": [];
  "open-api-key-remark-editor": [option: ProviderInput["auth"]["apiKeyOptions"][number]];
  "add-local-api-key": [];
  "save-managed-api-key-remark": [];
  "set-default-managed-api-key": [option: ProviderInput["auth"]["apiKeyOptions"][number]];
  "copy-managed-api-key": [option: ProviderInput["auth"]["apiKeyOptions"][number]];
  "delete-managed-api-key": [option: ProviderInput["auth"]["apiKeyOptions"][number]];
}>();

const currentProtocol = computed(() =>
  providerProtocolDescriptor(props.providerProtocols, props.draft.identity.protocol),
);

const visibleAuthModes = computed(() => currentProtocol.value?.authModes ?? []);
const currentAuthMode = computed(() =>
  visibleAuthModes.value.find((mode) => mode.mode === props.draft.auth.mode),
);

const showAuthModePicker = computed(() => visibleAuthModes.value.length > 1);
const managingSavedApiKeys = computed(() => Boolean(props.draft.id && props.apiKeyManagerProvider));
const sharedFields = computed(() => {
  const fields = new Map<string, ProviderAuthFieldDescriptor[]>();
  for (const mode of visibleAuthModes.value) {
    for (const field of mode.fields) {
      const occurrences = fields.get(field.field) ?? [];
      occurrences.push(field);
      fields.set(field.field, occurrences);
    }
  }
  return [...fields.values()]
    .filter((occurrences) => occurrences.length > 1)
    .map((occurrences) => occurrences.find((field) => !field.readonly) ?? occurrences[0]!);
});
const credentialSections = computed(() => {
  const sharedNames = new Set(sharedFields.value.map((field) => field.field));
  return visibleAuthModes.value
    .filter((mode) => !(managingSavedApiKeys.value && mode.mode === "apiKey"))
    .map((mode) => ({
      ...mode,
      fields: mode.fields.filter((field) => !sharedNames.has(field.field)),
    }));
});
const showCredentialPanel = computed(() =>
  credentialSections.value.length > 0 || currentProtocol.value?.browserLoginSupported,
);

/// 非当前选中的认证方式默认收起为单行摘要，避免多凭据共存时把表单拉得很长；
/// 用户点击「展开」或切换选中该方式时立即展开输入项。
const expandedModes = ref<AuthMode[]>([]);
watch(
  () => props.draft.identity.protocol,
  () => {
    expandedModes.value = [];
  },
);

function isModeExpanded(mode: AuthMode) {
  return (
    credentialSections.value.length <= 1
    || props.draft.auth.mode === mode
    || expandedModes.value.includes(mode)
  );
}

function toggleModeExpanded(mode: AuthMode) {
  if (props.draft.auth.mode === mode) return;
  if (expandedModes.value.includes(mode)) {
    expandedModes.value = expandedModes.value.filter((item) => item !== mode);
  } else {
    expandedModes.value = [...expandedModes.value, mode];
  }
}

function modeHasConfiguredValue(mode: AuthMode, fields: ProviderAuthFieldDescriptor[]) {
  if (mode === "session" && props.draft.auth.newApiSession) return true;
  return fields.some((field) => {
    const value = props.draft.auth[field.field as keyof ProviderInput["auth"]];
    return typeof value === "string" && Boolean(value.trim());
  });
}

/// 当前认证方式还缺哪些字段。助手、字段红框和聚焦使用同一份缺口结论，
/// 不在界面上各算一套。
const missingAuthFields = computed<string[]>(() => {
  const schema = currentAuthMode.value;
  if (!schema) return [];
  const fields = new Set<string>();
  for (const group of missingCredentialRequirements(props.draft, schema)) {
    for (const field of group) fields.add(field);
  }
  return [...fields];
});

function updateField(field: ProviderAuthFieldDescriptor, value: string) {
  if (field.readonly) return;
  const key = field.field as keyof ProviderInput["auth"];
  if (!(key in props.draft.auth)) return;
  if (props.draft.auth[key] === value) return;
  (props.draft.auth as unknown as Record<string, unknown>)[key as string] = value;
  if (field.field === "apiKey") {
    syncApiKeySelection();
  } else if (field.field === "sessionCookie") {
    props.draft.auth.newApiSession = null;
  } else if (field.field === "accessToken") {
    invalidateRefreshTokenChain();
  } else if (field.field === "loginUsername" || field.field === "loginPassword") {
    invalidatePasswordSession();
  }
}

function selectMode(mode: AuthMode) {
  if (props.disabled || !visibleAuthModes.value.some((candidate) => candidate.mode === mode)) {
    return;
  }
  if (mode === props.draft.auth.mode) {
    return;
  }

  // 选择认证方式不等于重新登录或删除凭据；实际输入变更单独处理。
  props.draft.auth.mode = mode;
}

function invalidatePasswordSession() {
  if (props.draft.auth.mode === "password") {
    props.draft.auth.newApiSession = null;
    props.draft.auth.sessionCookie = "";
    props.draft.auth.apiUser = "";
    clearTokenChain();
  }
}

function clearTokenChain() {
  props.draft.auth.accessToken = "";
  props.draft.auth.refreshToken = "";
  props.draft.auth.accessTokenExpiresAt = null;
}

function invalidateRefreshTokenChain() {
  props.draft.auth.refreshToken = "";
  props.draft.auth.accessTokenExpiresAt = null;
}

function syncApiKeySelection() {
  const current = props.draft.auth.apiKey.trim();
  props.draft.auth.apiKeyTokenId =
    props.apiKeyOptions.find((option) => option.key.trim() === current)?.tokenId || "";
}

const curlImportOpen = ref(false);
const curlImportText = ref("");
const curlImportError = ref("");

function importFromCurl() {
  curlImportError.value = "";
  const parsed = parseCurlAuthImport(curlImportText.value);
  if (!parsed) {
    curlImportError.value = "未识别到有效的 Cookie、Bearer 令牌或用户 ID，请从浏览器 Network 面板右键「复制为 cURL」后粘贴。";
    return;
  }
  const supportedModes = visibleAuthModes.value.map((item) => item.mode);
  const summary = applyCurlAuthToDraft(props.draft, parsed, supportedModes);
  if (!summary.appliedFields.length) {
    curlImportError.value = "当前协议不支持所粘贴请求中的认证字段，请核对中转站类型。";
    return;
  }
  if (summary.mode && !expandedModes.value.includes(summary.mode)) {
    expandedModes.value = [...expandedModes.value, summary.mode];
  }
  if (summary.appliedFields.includes("API Key")) {
    syncApiKeySelection();
  }
  // 立即清空临时粘贴框，避免原始请求头和 Cookie 长时间留在草稿外。
  curlImportText.value = "";
  curlImportOpen.value = false;
  Message.success(`已从常用浏览器请求导入：${summary.appliedFields.join("、")}`);
}
</script>

<template>
  <div
    :role="showAuthModePicker ? 'radiogroup' : 'group'"
    aria-label="认证方式"
    :aria-disabled="disabled || undefined"
    class="provider-form-page provider-credentials-page"
  >
    <section v-if="showCredentialPanel" class="provider-form-block provider-credential-active-panel">
      <header class="provider-form-block-header">
        <span class="provider-form-block-icon"><IconLock /></span>
        <div><strong>认证凭据</strong></div>
        <div class="provider-credential-tools">
          <a-button
            type="text"
            size="small"
            :disabled="disabled"
            title="复用 Dia / Arc / Zen / Chrome / Safari 等常用浏览器中已登录的会话"
            @click="curlImportOpen = !curlImportOpen; curlImportError = ''"
          >
            <template #icon><IconCode /></template>
            从 cURL 导入
          </a-button>
          <a-button
            v-if="draft.id && providerCredentials"
            type="text"
            size="small"
            @click="providerCredentials.open(draft.id)"
          >凭据详情</a-button>
        </div>
      </header>
      <div class="provider-form-block-body provider-primary-credentials">
        <div v-if="curlImportOpen" class="provider-curl-import">
          <p class="provider-curl-import-hint">
            已在常用浏览器（Chrome / Edge / Dia / Arc / Zen / Safari 等）登录？打开开发者工具 Network，右键任意已登录请求 →「复制为 cURL」或「复制为 fetch」并粘贴，直接复用当前认证，无需重新登录。
          </p>
          <a-textarea
            v-model="curlImportText"
            :disabled="disabled"
            :auto-size="{ minRows: 3, maxRows: 6 }"
            placeholder="粘贴 curl 'https://...' -H 'cookie: ...' 或 fetch(...) 片段（仅本地提取认证字段）"
          />
          <p v-if="curlImportError" class="provider-curl-import-error">{{ curlImportError }}</p>
          <div class="provider-curl-import-actions">
            <a-button size="small" type="primary" :disabled="disabled || !curlImportText.trim()" @click="importFromCurl">解析并填入</a-button>
            <a-button size="small" @click="curlImportOpen = false; curlImportText = ''; curlImportError = ''">收起</a-button>
          </div>
        </div>
        <div v-if="showBrowserLogin" class="provider-browser-login">
          <IconUser class="provider-browser-login-icon" />
          <div class="provider-browser-login-copy">
            <strong>在浏览器中登录</strong>
            <span>登录一次 GitHub / Linux DO 后可在「管理登录账号」跨站点复用，免反复验证。</span>
          </div>
          <div class="provider-browser-login-actions">
            <a-button v-if="loginAccounts" type="text" size="small" @click="loginAccounts.open(draft.auth.browserBinding?.accountId ?? undefined)">管理登录账号</a-button>
            <a-button
              :loading="startingBrowserLogin"
              :disabled="disabled || !draft.identity.baseUrl.trim()"
              @click="emit('login-and-import')"
            >登录并导入</a-button>
          </div>
        </div>
        <div class="provider-auth-sections">
          <section
            v-for="mode in credentialSections"
            :key="mode.mode"
            class="provider-auth-section"
            :class="{
              'is-active': draft.auth.mode === mode.mode,
              'is-collapsed': !isModeExpanded(mode.mode),
            }"
            :aria-label="mode.label"
          >
            <header class="provider-auth-section-heading">
              <span class="provider-auth-mode-icon">
                <ProviderAuthIcon :mode="mode.mode" :size="18" :decorative="true" />
              </span>
              <strong>{{ mode.label }}</strong>
              <span
                v-if="!isModeExpanded(mode.mode)"
                class="provider-auth-section-badge"
                :class="{ 'is-filled': modeHasConfiguredValue(mode.mode, mode.fields) }"
              >
                {{ modeHasConfiguredValue(mode.mode, mode.fields) ? "已配置" : "未填写" }}
              </span>
              <button
                v-if="draft.auth.mode !== mode.mode && credentialSections.length > 1"
                type="button"
                class="provider-auth-section-expand"
                :aria-expanded="isModeExpanded(mode.mode)"
                @click="toggleModeExpanded(mode.mode)"
              >
                {{ isModeExpanded(mode.mode) ? "收起" : "展开" }}
              </button>
              <label
                v-if="showAuthModePicker"
                class="provider-auth-section-choice"
                :class="{ 'is-selected': draft.auth.mode === mode.mode, 'is-disabled': disabled }"
              >
                <input
                  type="radio"
                  :name="authGroupName"
                  :value="mode.mode"
                  :checked="draft.auth.mode === mode.mode"
                  :disabled="disabled"
                  :aria-label="`使用${mode.label}认证`"
                  @change="selectMode(mode.mode)"
                />
                <span>{{ draft.auth.mode === mode.mode ? '当前使用' : '用于连接' }}</span>
              </label>
            </header>
            <div v-if="isModeExpanded(mode.mode)" class="provider-field-grid">
              <p v-if="draft.auth.newApiSession && mode.mode === 'session'" class="provider-credential-inline-note provider-field-wide">
                <IconCheckCircle /> 已登录 {{ draft.auth.loginUsername || draft.auth.apiUser }}，会话自动续期。JWT 和 Cookie 可在“凭据详情”中查看和管理。
              </p>
              <ProviderCredentialFields v-else
                :fields="mode.fields"
                :required-fields="currentAuthMode?.requiredFields ?? []"
                :invalid-fields="missingAuthFields"
                :draft="draft"
                @copy-api-key="emit('copy-api-key')"
                @update-field="updateField"
              />
              <p v-if="mode.note && !(draft.auth.newApiSession && mode.mode === 'session')" class="provider-credential-inline-note provider-field-wide">
                {{ mode.note }}
              </p>
            </div>
          </section>
        </div>
        <div v-if="sharedFields.length" class="provider-field-grid provider-credential-shared-fields">
          <ProviderCredentialFields
            :fields="sharedFields"
            :required-fields="currentAuthMode?.requiredFields ?? []"
            :invalid-fields="missingAuthFields"
            :draft="draft"
            @copy-api-key="emit('copy-api-key')"
            @update-field="updateField"
          />
        </div>
        <slot name="assistant" />
      </div>
    </section>

    <ProviderApiKeyVault
      v-if="managingSavedApiKeys && apiKeyManagerProvider"
      :add-visible="apiKeyAddVisible"
      :add-remark="apiKeyAddRemark"
      :add-value="apiKeyAddValue"
      :remark-visible="apiKeyRemarkVisible"
      :remark-value="apiKeyRemarkValue"
      :remark-target="apiKeyRemarkTarget"
      :provider="apiKeyManagerProvider"
      :operation="apiKeyManagerOperation"
      :keys="apiKeyOptions"
      :remote-managed="apiKeyRemoteManaged"
      @update:add-visible="emit('update:api-key-add-visible', $event)"
      @update:add-remark="emit('update:api-key-add-remark', $event)"
      @update:add-value="emit('update:api-key-add-value', $event)"
      @update:remark-visible="emit('update:api-key-remark-visible', $event)"
      @update:remark-value="emit('update:api-key-remark-value', $event)"
      @sync="emit('sync-remote-api-keys')"
      @show-create="emit('open-api-key-create-editor')"
      @show-settings="emit('open-api-key-settings-editor', $event)"
      @show-add="emit('open-api-key-add-panel')"
      @show-remark="emit('open-api-key-remark-editor', $event)"
      @add-local="emit('add-local-api-key')"
      @save-remark="emit('save-managed-api-key-remark')"
      @set-default="emit('set-default-managed-api-key', $event)"
      @copy="emit('copy-managed-api-key', $event)"
      @delete="emit('delete-managed-api-key', $event)"
    >
      <template #header-actions>
        <a-button v-if="!showCredentialPanel && draft.id && providerCredentials" type="text" size="small" @click="providerCredentials.open(draft.id)">凭据详情</a-button>
        <label
          v-if="showAuthModePicker"
          class="provider-auth-section-choice"
          :class="{ 'is-selected': draft.auth.mode === 'apiKey', 'is-disabled': disabled }"
        >
          <input
            type="radio"
            :name="authGroupName"
            value="apiKey"
            :checked="draft.auth.mode === 'apiKey'"
            :disabled="disabled"
            aria-label="使用 API Key 认证"
            @change="selectMode('apiKey')"
          />
          <span>{{ draft.auth.mode === 'apiKey' ? '当前使用' : '用于连接' }}</span>
        </label>
      </template>
    </ProviderApiKeyVault>
  </div>
</template>
