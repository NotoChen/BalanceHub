import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { createRenderer, nextTick, reactive, ref } from "vue";
import { loadSource } from "./helpers/load-source.ts";
import { withTimeout } from "../src/utils/promise-timeout.ts";
import type {
  GatewayConfig,
  GatewayHealthProbeResult,
  GatewayRoutePreview,
  GatewayStatus,
} from "../src/stores/provider-types.ts";

type SetupComponent = {
  setup: (props: any, context: any) => Record<string, any>;
};

function mount(t: TestContext, component: SetupComponent, props: any = {}) {
  const renderer = createRenderer<object, object>({
    patchProp() {},
    insert() {},
    remove() {},
    createElement: () => ({}),
    createText: () => ({}),
    createComment: () => ({}),
    setText() {},
    setElementText() {},
    parentNode: () => null,
    nextSibling: () => null,
  });
  let state!: Record<string, any>;
  const emitted: { name: string; args: unknown[] }[] = [];
  const app = renderer.createApp({
    setup() {
      state = component.setup(props, {
        expose() {},
        emit(name: string, ...args: unknown[]) {
          emitted.push({ name, args });
        },
      });
      return () => null;
    },
  });
  app.mount({});
  let active = true;
  const dispose = () => {
    if (active) {
      active = false;
      app.unmount();
    }
  };
  t.after(dispose);
  return { state, emitted, dispose };
}

async function settle() {
  for (let index = 0; index < 20; index += 1) await Promise.resolve();
  await nextTick();
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}

function makeGatewayConfig(overrides: Partial<GatewayConfig> = {}): GatewayConfig {
  return {
    enabled: false,
    bindHost: "127.0.0.1",
    port: 18789,
    apiKey: "bh-old-key",
    defaultGroupId: null,
    routingGroups: [],
    modelAliases: [],
    failover: {
      maxAttempts: 3,
      connectTimeoutSecs: 10,
      readTimeoutSecs: 180,
      cooldown429Secs: 60,
      cooldown5xxSecs: 30,
      skipZeroBalance: true,
      notifyOnFailover: false,
      stickySessionTtlSecs: 300,
      dailyBudgetUsd: null,
      budgetAction: "warn",
      promptMasking: false,
      streamForNonStream: false,
    },
    ...overrides,
  };
}

function makeGatewayStatus(overrides: Partial<GatewayStatus> = {}): GatewayStatus {
  return {
    running: true,
    enabled: true,
    bindHost: "127.0.0.1",
    port: 18789,
    baseUrl: "http://127.0.0.1:18789",
    apiKey: "bh-old-key",
    activeInFlight: 0,
    activeStickySessions: 0,
    totalRequests: 0,
    successRequests: 0,
    failoverRequests: 0,
    failedRequests: 0,
    totalInputTokens: 0,
    totalOutputTokens: 0,
    totalCachedTokens: 0,
    totalCostUsd: 0,
    rolling24hCostUsd: 0,
    rolling24hGroupCosts: {},
    activeCooldowns: [],
    providerHealth: [],
    ...overrides,
  };
}

function makePreview(model: string): GatewayRoutePreview {
  return {
    requestedModel: model,
    resolvedModel: model,
    groupId: "grp-1",
    groupName: "主力组",
    strategy: "healthFirst",
    protocol: "anthropicMessages",
    intentOffloaded: false,
    offloadedModel: null,
    groupDailyBudgetUsd: null,
    groupRolling24hCostUsd: 0,
    candidates: [],
  };
}

test("LocalGatewayDrawer: 过期预演不回写、关闭时释放延迟订阅、失败释放忙碌态且轮换密钥持久化同步", async (t) => {
  const settingsStore = {
    settings: reactive({
      gateway: makeGatewayConfig({ apiKey: "bh-old-key", enabled: false }),
    }),
  };

  const listenDeferred = deferred<() => void>();
  let unlistenCalls = 0;
  const previewA = deferred<GatewayRoutePreview>();
  const previewB = deferred<GatewayRoutePreview>();
  const previewCalls: string[] = [];
  const startDeferred = deferred<GatewayStatus>();
  let failNextKeyReset = true;

  const gatewayStore = {
    drawerInitialTab: "overview" as const,
    pendingRoutePreview: ref(null),
    pendingLogSearch: ref(null),
    consumePendingRoutePreview: () => null,
    consumePendingLogSearch: () => null,
  };

  const { default: Drawer } = await loadSource<{ default: SetupComponent }>(
    "components/LocalGatewayDrawer.vue",
    {
      "@arco-design/web-vue": {
        Message: {
          success() {},
          warning() {},
          error() {},
          info() {},
        },
      },
      "@lucide/vue": { Power: {}, Radio: {}, ShieldAlert: {} },
      "../api/transport": {
        listen: () => listenDeferred.promise,
      },
      "../stores/gateway": {
        useGatewayStore: () => gatewayStore,
      },
      "../stores/settings": {
        useSettingsStore: () => settingsStore,
      },
      "../composables/useClipboard": {
        copyText: async () => {},
      },
      "../utils/promise-timeout": {
        withTimeout,
      },
      "./gateway/gatewayFormat": {
        cloneGatewayConfig: (cfg?: GatewayConfig) =>
          JSON.parse(JSON.stringify(cfg ?? makeGatewayConfig())),
        normalizePreviewProtocol: (protocol: string) =>
          protocol === "openaiChat" || protocol === "openaiResponses" || protocol === "geminiGenerate"
            ? protocol
            : "anthropicMessages",
      },
      "./gateway/GatewayOverviewTab.vue": { default: {} },
      "./gateway/GatewayRoutesTab.vue": { default: {} },
      "./gateway/GatewayAnalyticsTab.vue": { default: {} },
      "./gateway/GatewayLogsTab.vue": { default: {} },
      "../api/gateway": {
        isGatewayAvailable: () => true,
        getGatewayStatus: async () => makeGatewayStatus({ running: false, enabled: false }),
        listGatewayLogs: async () => [],
        getGatewayAnalytics: async () => null,
        startGateway: () => startDeferred.promise,
        stopGateway: async () => makeGatewayStatus({ running: false, enabled: false }),
        saveGatewayConfig: async (cfg: GatewayConfig) =>
          makeGatewayStatus({ apiKey: cfg.apiKey, enabled: cfg.enabled }),
        regenerateGatewayApiKey: async () => {
          if (failNextKeyReset) {
            failNextKeyReset = false;
            throw new Error("模拟密钥轮换失败");
          }
          return makeGatewayStatus({
            running: false,
            apiKey: "bh-rotated-key-999",
            enabled: false,
          });
        },
        clearGatewayCooldowns: async () => makeGatewayStatus(),
        clearGatewayProviderCooldown: async () => makeGatewayStatus(),
        clearGatewayLogs: async () => makeGatewayStatus(),
        probeGatewayHealth: async (): Promise<GatewayHealthProbeResult> => ({
          ok: true,
          latencyMs: 12,
          modelCount: 3,
          message: "ok",
        }),
        previewGatewayRoute: (model: string) => {
          previewCalls.push(model);
          return previewCalls.length === 1 ? previewA.promise : previewB.promise;
        },
        recommendGatewayGroups: async () => [],
        testGatewayRoute: async () => {
          throw new Error("boom");
        },
      },
    },
  );

  const props = reactive({ visible: true, providers: [] });
  const { state } = mount(t, Drawer, props);
  await settle();

  // 1. 并发触发两次路由预演：第二次不被丢弃，且第一次晚返回时不得覆盖第二次结果
  const pA = state.runRoutePreview("claude-old", "anthropicMessages");
  const pB = state.runRoutePreview("claude-new", "anthropicMessages");
  assert.deepEqual(previewCalls, ["claude-old", "claude-new"]);
  assert.equal(state.previewLoading.value, true);

  previewB.resolve(makePreview("claude-new"));
  await pB;
  assert.equal(state.routePreview.value?.requestedModel, "claude-new");
  assert.equal(state.previewLoading.value, false);

  previewA.resolve(makePreview("claude-old"));
  await pA;
  assert.equal(
    state.routePreview.value?.requestedModel,
    "claude-new",
    "stale earlier route preview must not overwrite newer preview",
  );

  // 2. 失败路径必须释放 busy 状态；成功后轮换密钥同步到 settingsStore，重开抽屉不回退旧密钥
  await state.resetKey();
  assert.equal(state.busy.value, false);
  assert.equal(settingsStore.settings.gateway.apiKey, "bh-old-key");

  await state.resetKey();
  assert.equal(state.busy.value, false);
  assert.equal(state.draft.value.apiKey, "bh-rotated-key-999");
  assert.equal(settingsStore.settings.gateway.apiKey, "bh-rotated-key-999");

  // 3. 启动请求在途时关闭抽屉不被锁定；延迟 resolve 的 listen 回调必须立即 unlisten 防泄漏
  const togglePromise = state.toggleGateway();
  assert.equal(state.busy.value, true);
  props.visible = false;
  await settle();

  listenDeferred.resolve(() => {
    unlistenCalls += 1;
  });
  await settle();
  assert.equal(unlistenCalls, 1, "delayed listen() resolving after drawer close must immediately unlisten");

  startDeferred.reject(new Error("模拟启动失败"));
  await togglePromise;
  assert.equal(state.busy.value, false, "busy flag must reset after toggle failure");

  // 重开抽屉后应保留已轮换的新密钥而非旧密钥
  props.visible = true;
  await settle();
  assert.equal(state.draft.value.apiKey, "bh-rotated-key-999");
});

test("useGatewayStore: 过期 refreshStatus 不得覆盖更新的 toggleGatewayRunning 结果且失败必释放 toggling", async () => {
  const settingsStore = {
    settings: reactive({
      gateway: makeGatewayConfig({ enabled: false }),
    }),
  };

  const staleRefresh = deferred<GatewayStatus>();
  const startDeferred = deferred<GatewayStatus>();
  let failStop = false;

  const { useGatewayStore } = await loadSource<{
    useGatewayStore: () => Record<string, any>;
  }>("stores/gateway.ts", {
    pinia: {
      defineStore: (_id: string, setup: () => Record<string, any>) => setup,
    },
    "@arco-design/web-vue": {
      Message: {
        success() {},
        warning() {},
        error() {},
        info() {},
      },
    },
    "./settings": {
      useSettingsStore: () => settingsStore,
    },
    "../utils/provider-display": {
      providerCardTitle: () => "测试站",
    },
    "../utils/promise-timeout": {
      withTimeout,
    },
    "../components/gateway/gatewayFormat": {
      cloneGatewayConfig: (cfg?: GatewayConfig) =>
        JSON.parse(JSON.stringify(cfg ?? makeGatewayConfig())),
      inferPreviewProtocol: () => "anthropicMessages",
    },
    "../api/gateway": {
      isGatewayAvailable: () => true,
      getGatewayStatus: () => staleRefresh.promise,
      startGateway: () => startDeferred.promise,
      stopGateway: async () => {
        if (failStop) throw new Error("停止失败");
        return makeGatewayStatus({ running: false, enabled: false });
      },
      saveGatewayConfig: async (cfg: GatewayConfig) =>
        makeGatewayStatus({ apiKey: cfg.apiKey, enabled: cfg.enabled }),
      clearGatewayCooldowns: async () => makeGatewayStatus(),
      clearGatewayProviderCooldown: async () => makeGatewayStatus(),
    },
  });

  const store = useGatewayStore();
  const refreshPromise = store.refreshStatus();
  const togglePromise = store.toggleGatewayRunning();
  assert.equal(store.toggling.value, true);

  startDeferred.resolve(
    makeGatewayStatus({ running: true, enabled: true, apiKey: "bh-live-key" }),
  );
  await togglePromise;
  assert.equal(store.toggling.value, false);
  assert.equal(store.status.value?.running, true);
  assert.equal(settingsStore.settings.gateway.apiKey, "bh-live-key");

  // 较早发起的 refreshStatus 返回旧的 running=false，不得覆盖较新的 running=true
  staleRefresh.resolve(makeGatewayStatus({ running: false, enabled: false }));
  await refreshPromise;
  assert.equal(
    store.status.value?.running,
    true,
    "stale refreshStatus must not overwrite newer toggleGatewayRunning status",
  );

  // 停止失败后 toggling 必须释放
  failStop = true;
  await store.toggleGatewayRunning();
  assert.equal(store.toggling.value, false);
});
