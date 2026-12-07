<script setup lang="ts">
import { computed, inject, onUnmounted, ref, watch } from "vue";
import { Modal } from "@arco-design/web-vue";
import { open } from "@tauri-apps/plugin-dialog";
import { Globe, Download, FolderOpen, RefreshCw, Play, Copy, Check } from "@lucide/vue";
import { BROWSER_RUNTIME_CONTEXT } from "../composables/useBrowserRuntime";
import { copyText } from "../composables/useClipboard";
import { isWebHost } from "../api/transport.ts";
import { inspectBrowserRuntimeBrowser, type BrowserInfo, type BrowserSelection } from "../api/browser-runtime";
import { formatProgress } from "../utils/progress-display";
import ContextDetails from "./ContextDetails.vue";

const runtime = inject(BROWSER_RUNTIME_CONTEXT);
const state = computed(() => runtime?.state.value ?? null);
const DEFAULT_REMOTE_ENDPOINT = "http://127.0.0.1:9222";
const selected = ref<BrowserSelection>({ mode: "managed" });
const remoteEndpoint = ref(DEFAULT_REMOTE_ENDPOINT);
const customBrowser = ref<BrowserInfo | null>(null);
const customPath = ref("");
const touched = ref(false);
const showManagedFallback = ref(false);
const picking = ref(false);
const pickerError = ref("");
const copiedLaunchCommand = ref(false);
let copiedTimer: ReturnType<typeof setTimeout> | null = null;
let pickerRequest = 0;
const operating = computed(() => state.value?.phase === "installing" || state.value?.phase === "checking");
const busy = computed(() => Boolean(runtime?.pending.value));
const browsers = computed(() => {
  const items = state.value?.systemBrowsers ?? [];
  const custom = customBrowser.value;
  return custom && !items.some((item) => item.path === custom.path) ? [...items, custom] : items;
});
const remoteBrowsers = computed(() =>
  (state.value?.remoteBrowsers ?? []).filter((item) => Boolean(item.cdpEndpoint)),
);
const remoteLaunchCommand = computed(() => {
  const portMatch = remoteEndpoint.value.trim().match(/:(\d{1,5})\b/) || remoteEndpoint.value.trim().match(/^(\d{1,5})$/);
  const port = portMatch?.[1] || "9222";
  const primary = browsers.value[0]?.path?.trim() || "";
  if (primary && (/^[a-zA-Z]:[\\/]/.test(primary) || primary.includes("\\"))) {
    return `& "${primary}" --remote-debugging-port=${port} --user-data-dir="$env:LOCALAPPDATA\\BalanceHub\\browser-debug"`;
  }
  const binary = primary || "google-chrome";
  return `"${binary}" --remote-debugging-port=${port} --user-data-dir="$HOME/.cache/balancehub-browser-debug"`;
});
async function copyLaunchCommand() {
  try {
    await copyText(remoteLaunchCommand.value);
    copiedLaunchCommand.value = true;
    if (copiedTimer !== null) clearTimeout(copiedTimer);
    copiedTimer = setTimeout(() => { copiedLaunchCommand.value = false; copiedTimer = null; }, 2_000);
  } catch (error) {
    pickerError.value = String(error);
  }
}
const hasSystemBrowsers = computed(() => browsers.value.length > 0);
/// 仅当本机没有 Chromium 浏览器、已选用/已安装独立 Chromium、验证失败回退或用户主动展开时，
/// 才展示「独立 Chromium」下载选项；本机已有可用 Chromium 时默认直接复用。
const managedOptionVisible = computed(() =>
  !hasSystemBrowsers.value
  || showManagedFallback.value
  || selected.value.mode === "managed"
  || Boolean(state.value?.browser?.managed)
  || state.value?.phase === "failed",
);
const fallbackBrowser = computed(() => {
  if (state.value?.phase !== "failed") return null;
  if (selected.value.mode === "system") {
    return browsers.value.find((item) => item.path !== selectedPath.value) ?? null;
  }
  if (selected.value.mode === "remote") {
    return browsers.value[0] ?? null;
  }
  return null;
});
function switchAndApply(next: BrowserSelection) {
  touched.value = true;
  selected.value = next;
  apply();
}
const choice = computed({
  get: () => {
    if (selected.value.mode === "managed") return "managed";
    if (selected.value.mode === "remote") {
      const endpoint = selected.value.endpoint;
      if (remoteBrowsers.value.some((item) => item.cdpEndpoint === endpoint)) {
        return `remote:${endpoint}`;
      }
      return "remote";
    }
    return selected.value.path;
  },
  set: (value: string) => {
    touched.value = true;
    if (value === "managed") {
      selected.value = { mode: "managed" };
    } else if (value.startsWith("remote:")) {
      const endpoint = value.slice("remote:".length);
      remoteEndpoint.value = endpoint;
      selected.value = { mode: "remote", endpoint };
    } else if (value === "remote") {
      selected.value = { mode: "remote", endpoint: remoteEndpoint.value.trim() || DEFAULT_REMOTE_ENDPOINT };
    } else {
      selected.value = { mode: "system", path: value };
    }
  },
});
const selectedPath = computed(() => selected.value.mode === "system" ? selected.value.path : "");
const remoteReady = computed(() =>
  Boolean(state.value?.ready && state.value.selection.mode === "remote" && state.value.browser?.cdpEndpoint),
);
const canApply = computed(() =>
  !busy.value && !picking.value && (selected.value.mode !== "remote" || Boolean(remoteEndpoint.value.trim())),
);
const downloadBytes = computed(() => (state.value?.runtimeDownloadBytes ?? 0)
  + (selected.value.mode === "managed" ? state.value?.browserDownloadBytes ?? 0 : 0));
const needsInstall = computed(() => !state.value?.runtimeReady || downloadBytes.value > 0);
const downloadSummary = computed(() => {
  const parts = [];
  if (state.value?.runtimeDownloadBytes) parts.push("辅助组件（Node.js 与 Playwright）");
  if (selected.value.mode === "managed" && state.value?.browserDownloadBytes) parts.push("独立 Chromium");
  const size = (downloadBytes.value / 1024 / 1024).toLocaleString("zh-CN", { maximumFractionDigits: 1 });
  if (selected.value.mode === "system") {
    return `仅下载${parts.join("和")}，约 ${size} MiB（复用本机浏览器，无需下载独立 Chromium）。`;
  }
  if (selected.value.mode === "remote") {
    return `仅下载${parts.join("和")}，约 ${size} MiB（连接已开启远程调试端口的现有浏览器，无需下载独立 Chromium）。`;
  }
  return `将下载${parts.join("和")}，约 ${size} MiB。`;
});
const primaryLabel = computed(() => {
  if (needsInstall.value) {
    return state.value?.runtimeReady ? "下载独立浏览器" : "安装辅助组件";
  }
  if (selected.value.mode === "remote") {
    return touched.value ? "连接并验证" : "验证连接";
  }
  return touched.value ? "使用并验证" : "验证浏览器";
});

function syncSelection(selection: BrowserSelection) {
  selected.value = selection;
  if (selection.mode === "remote" && selection.endpoint) {
    remoteEndpoint.value = selection.endpoint;
  }
}

watch(remoteEndpoint, (value) => {
  const current = selected.value;
  if (current.mode === "remote") {
    const trimmed = value.trim();
    if (current.endpoint !== trimmed) {
      touched.value = true;
      selected.value = { mode: "remote", endpoint: trimmed };
    }
  }
});

watch(() => runtime?.visible.value, (visible) => {
  pickerRequest++;
  picking.value = false;
  pickerError.value = "";
  if (visible) {
    touched.value = false;
    customBrowser.value = null;
    customPath.value = "";
    syncSelection(state.value?.selection ?? { mode: "managed" });
  }
}, { immediate: true });
watch(() => state.value?.selection, (selection) => {
  if (selection && !touched.value) syncSelection(selection);
});
watch(() => state.value?.phase, (phase) => {
  if (phase === "ready" && state.value) { syncSelection(state.value.selection); touched.value = false; }
});
onUnmounted(() => {
  pickerRequest++;
  if (copiedTimer !== null) clearTimeout(copiedTimer);
});

async function inspect(path: string, request: number) {
  const browser = await inspectBrowserRuntimeBrowser(path);
  if (request !== pickerRequest || !runtime?.visible.value) return;
  customBrowser.value = browser;
  choice.value = browser.path;
}

async function browse() {
  const request = ++pickerRequest;
  picking.value = true;
  pickerError.value = "";
  try {
    const path = await open({ title: "选择 Chrome、Edge 或其他 Chromium 浏览器", multiple: false, directory: false });
    if (!path || typeof path !== "string" || request !== pickerRequest || !runtime?.visible.value) return;
    await inspect(path, request);
  } catch (error) {
    if (request === pickerRequest) pickerError.value = String(error);
  } finally {
    if (request === pickerRequest) picking.value = false;
  }
}

async function inspectCustom() {
  const path = customPath.value.trim();
  if (!path || picking.value) return;
  const request = ++pickerRequest;
  picking.value = true;
  pickerError.value = "";
  try {
    await inspect(path, request);
  } catch (error) {
    if (request === pickerRequest) pickerError.value = String(error);
  } finally {
    if (request === pickerRequest) picking.value = false;
  }
}

function apply() {
  if (needsInstall.value) void runtime?.install(selected.value);
  else void runtime?.selectBrowser(selected.value);
}
function remove() {
  Modal.confirm({ title: "卸载浏览器辅助组件", content: "将删除辅助组件、独立 Chromium 和临时签到会话。已保存的登录账号、站点凭据和签到记录保留，可在登录账号管理中单独清除。",
    okText: "确认卸载", cancelText: "取消", onOk: () => { void runtime?.uninstall(); } });
}
</script>

<template>
  <a-modal v-if="runtime" v-model:visible="runtime.visible.value" width="min(640px, calc(100vw - 32px))" :footer="false" modal-class="surface-modal">
    <template #title><span class="browser-component-heading"><Globe :size="20" /> 浏览器登录与验证</span></template>
    <div class="browser-component-content">
      <a-alert :type="state?.phase === 'failed' ? 'error' : state?.ready ? 'success' : 'info'" role="status">{{ state?.message || '正在检测本机环境…' }}</a-alert>
      <section v-if="state" class="browser-component-selection" aria-label="浏览器选择">
        <header><strong>选用浏览器</strong><span>辅助组件{{ state.runtimeReady ? '已安装' : state.phase === 'needsUpdate' ? '需要更新' : '待安装' }}</span></header>
        <a-radio-group v-model="choice" direction="vertical" :disabled="busy || operating" class="browser-component-options">
          <a-radio v-for="(browser, index) in browsers" :key="browser.path" :value="browser.path">
            <span>{{ browser.name }}</span>
            <span v-if="state.ready && !state.browser?.managed && !state.browser?.cdpEndpoint && state.browser?.path === browser.path" class="browser-component-active">使用中 · {{ state.browser.version }}</span>
            <span v-else-if="browser.experimental" class="browser-component-note">定制外壳 · 需启动验证</span>
            <span v-else-if="index === 0" class="browser-component-active">推荐 · 复用本机</span>
          </a-radio>
          <a-radio
            v-for="remote in remoteBrowsers"
            :key="remote.cdpEndpoint"
            :value="`remote:${remote.cdpEndpoint}`"
          >
            <span>{{ remote.name }}</span>
            <span v-if="state.ready && state.browser?.cdpEndpoint === remote.cdpEndpoint" class="browser-component-active">使用中 · {{ state.browser?.version || remote.version }}</span>
            <span v-else class="browser-component-active">已探测 · 复用现有登录态</span>
          </a-radio>
          <a-radio value="remote">
            <span>{{ remoteBrowsers.length ? '手动填写其他远程调试端口' : '连接已开启远程调试的浏览器' }}</span>
            <span v-if="remoteReady && !remoteBrowsers.some((item) => item.cdpEndpoint === state?.browser?.cdpEndpoint)" class="browser-component-active">使用中 · {{ state.browser?.version || state.browser?.cdpEndpoint }}</span>
            <span v-else class="browser-component-note">直接复用日常浏览器的登录态与已存密码</span>
          </a-radio>
          <a-radio v-if="managedOptionVisible" value="managed">
            <span>独立 Chromium</span>
            <span v-if="state.ready && state.browser?.managed" class="browser-component-active">使用中 · {{ state.browser.version }}</span>
            <span v-else class="browser-component-note">{{ hasSystemBrowsers ? '本机浏览器不可用时的备选' : '推荐 · 本机未检测到 Chromium 浏览器' }}</span>
          </a-radio>
        </a-radio-group>
        <div v-if="selected.mode === 'remote'" class="browser-component-remote">
          <div class="browser-component-remote-row">
            <a-input
              v-model="remoteEndpoint"
              size="small"
              placeholder="9222 或 http://127.0.0.1:9222"
              :disabled="busy || operating"
              @press-enter="canApply && apply()"
            />
            <a-button size="small" :disabled="busy || operating" @click="copyLaunchCommand">
              <template #icon><Check v-if="copiedLaunchCommand" :size="13" /><Copy v-else :size="13" /></template>
              {{ copiedLaunchCommand ? '已复制启动命令' : '复制启动命令' }}
            </a-button>
          </div>
          <p class="browser-component-note">仅允许本机回环地址（<code>127.0.0.1</code> / <code>localhost</code> / <code>::1</code>）。只新建临时标签页完成登录或验证，结束后自动断开连接，不关闭你的浏览器，也不会清理其他站点登录态。</p>
          <p class="browser-component-path" :title="remoteLaunchCommand">启动命令：<code>{{ remoteLaunchCommand }}</code></p>
        </div>
        <div v-if="hasSystemBrowsers && !managedOptionVisible" class="browser-component-fallback-toggle">
          <a-button type="text" size="mini" :disabled="busy || operating" @click="showManagedFallback = true">
            本机浏览器不可用？改为下载独立 Chromium
          </a-button>
        </div>
        <p v-if="selectedPath" class="browser-component-path" :title="selectedPath">{{ selectedPath }}</p>
        <p v-if="!browsers.length" class="browser-component-note">未自动检测到本机 Chromium 内核浏览器（Chrome / Edge / Brave / Vivaldi / Opera / Dia / Arc 等），可手动指定路径或安装独立 Chromium。</p>
        <div v-if="isWebHost" class="browser-component-custom-path">
          <a-input
            v-model="customPath"
            size="small"
            placeholder="输入服务器上的浏览器程序路径"
            :disabled="busy || operating"
            @press-enter="inspectCustom"
          />
          <a-button
            size="small"
            :disabled="busy || operating || !customPath.trim()"
            :loading="picking"
            @click="inspectCustom"
          >
            使用此路径
          </a-button>
        </div>
        <a-button v-else size="small" :disabled="busy || operating" :loading="picking" @click="browse"><template #icon><FolderOpen :size="14" /></template>选择其他浏览器</a-button>
      </section>

      <div v-if="operating" class="browser-component-operation">
        <a-progress v-if="state?.progress !== null && state?.progress !== undefined" :percent="state.progress">
          <template #text="{ percent }">{{ formatProgress(percent) }}</template>
        </a-progress>
        <p class="browser-component-note">可以关闭窗口，进度与取消操作保留在后台任务中。</p>
        <a-button :disabled="busy" @click="runtime.cancel">{{ state?.phase === 'checking' ? '取消验证' : '取消安装' }}</a-button>
      </div>
      <div v-else-if="state?.canInstall" class="browser-component-operation">
        <p v-if="downloadBytes > 0" class="browser-component-note">{{ downloadSummary }}</p>
        <p v-else-if="selected.mode === 'remote'" class="browser-component-note">将尝试连接所填本机 CDP 远程调试端口，验证连通性后直接复用该浏览器会话。</p>
        <p v-else class="browser-component-note">使用现有辅助组件，以独立临时环境验证浏览器启动。</p>
        <div class="browser-component-operation-actions">
          <a-button type="primary" :disabled="!canApply" @click="apply">
            <template #icon><Download v-if="needsInstall" :size="15" /><Play v-else :size="15" /></template>
            {{ primaryLabel }}
          </a-button>
          <a-button
            v-if="fallbackBrowser"
            :disabled="busy || picking"
            @click="switchAndApply({ mode: 'system', path: fallbackBrowser.path })"
          >改用 {{ fallbackBrowser.name }} 重试</a-button>
          <a-button
            v-else-if="state?.phase === 'failed' && selected.mode !== 'managed'"
            :disabled="busy || picking"
            @click="switchAndApply({ mode: 'managed' })"
          >改用独立 Chromium</a-button>
        </div>
      </div>
      <a-alert v-if="pickerError || runtime.error.value" type="error">{{ pickerError || runtime.error.value }}</a-alert>
      <div class="browser-component-footer">
        <a-button size="small" :disabled="busy || operating" @click="runtime.refresh(true)"><template #icon><RefreshCw :size="13" /></template>重新检测</a-button>
        <a-button v-if="state?.installed" size="small" :disabled="busy || operating || !state.canInstall" @click="runtime.install(selected, true)">修复组件</a-button>
        <a-button v-if="state?.canUninstall" size="small" status="danger" :disabled="busy || operating" @click="remove">卸载组件</a-button>
      </div>
      <ContextDetails label="下载内容与使用说明">
        <p>默认优先复用本机已安装的 Chromium 内核浏览器，仅下载轻量辅助组件（Node.js 与 Playwright）；仅在本机无可用 Chromium 或启动验证失败时，才推荐下载独立 Chromium。</p>
        <p>各账号默认使用独立登录环境；也可选择「连接已开启远程调试的浏览器（<code>--remote-debugging-port</code>）」直接复用你正在使用的 Chromium 浏览器会话与已存密码，或在编辑中转站时通过「从 cURL 导入」复用任意浏览器（含 Dia / Arc / Zen / Safari 等）的登录态。</p>
        <p>自动按 Chromium 内核特征发现本机浏览器（覆盖 Chrome、Edge、Brave、Vivaldi、Opera / GX / Air、Yandex、Naver Whale、Cent、QQ 浏览器、夸克、360 极速、Thorium、Helium、Cromite、Supermium 以及 Dia / Arc / Comet / ChatGPT Atlas 等），不局限于固定名称，非默认位置也可手动指定。</p>
        <p>Dia / Arc / Comet / ChatGPT Atlas 等深度定制外壳浏览器会自动识别并在启用时做独立启动验证；若外壳限制无头或调试管道导致验证失败，可一键换用其他 Chromium 浏览器或独立 Chromium。Zen / Firefox（Gecko 内核）与 Safari（WebKit 内核）无法直接复用。</p>
        <p>Linux 需要 Chromium 系统依赖，无桌面环境时以无头模式运行；Windows ARM64 的独立浏览器依赖系统的 x64 兼容支持。</p>
        <p>安装和切换均通过启动验证后生效，失败或取消保留原有选择。验证码要求人工操作时由你完成，App 会显示验证错误原因。</p>
      </ContextDetails>
    </div>
  </a-modal>
</template>

<style scoped>
.browser-component-heading { display: inline-flex; align-items: center; gap: 9px; }
.browser-component-content { display: flex; max-height: calc(100vh - 190px); flex-direction: column; align-items: stretch; gap: 20px; overflow: auto; padding: 2px 4px; color: var(--color-text-1); }
.browser-component-content p { margin: 0; line-height: 1.7; }
.browser-component-selection { display: grid; gap: 12px; padding: 16px; border: 1px solid var(--color-border-2); border-radius: 8px; background: var(--color-fill-1); }
.browser-component-selection header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; font-size: 13px; }
.browser-component-selection header > span { color: var(--color-text-3); font-size: 12px; }
.browser-component-options { display: flex; gap: 10px; }
.browser-component-options :deep(.arco-radio-label) { display: inline-flex; flex-wrap: wrap; gap: 6px 10px; }
.browser-component-selection > .arco-btn { justify-self: start; }
.browser-component-custom-path { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.browser-component-custom-path > :deep(.arco-input-wrapper) { flex: 1 1 220px; }
.browser-component-remote { display: grid; gap: 8px; padding: 10px 12px; border: 1px dashed var(--color-border-3); border-radius: 6px; background: var(--color-bg-2); }
.browser-component-remote-row { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.browser-component-remote-row > :deep(.arco-input-wrapper) { flex: 1 1 220px; }
.browser-component-remote code { padding: 1px 4px; border-radius: 4px; background: var(--color-fill-2); font: 11px/1.5 var(--font-mono, monospace); }
.browser-component-path { color: var(--color-text-3); font: 11px/1.6 var(--font-mono, monospace); overflow-wrap: anywhere; }
.browser-component-active { color: rgb(var(--success-6)); font-size: 12px; }
.browser-component-note { color: var(--color-text-3); font-size: 12px; }
.browser-component-operation { display: grid; justify-items: start; gap: 12px; }
.browser-component-operation > :deep(.arco-progress) { width: 100%; }
.browser-component-operation-actions { display: flex; flex-wrap: wrap; gap: 8px; }
.browser-component-footer { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
