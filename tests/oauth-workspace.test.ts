import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { createRenderer, nextTick, reactive, ref } from "vue";
import { createPinia, setActivePinia, defineStore } from "pinia";
import { loadSource } from "./helpers/load-source.ts";
import { withTimeout } from "../src/utils/promise-timeout.ts";
import {
  managedModelCount,
  quotaNumber,
  quotaPercent,
  quotaResetLabel,
} from "../src/utils/oauth-display.ts";
import { providerBoardSection } from "../src/utils/provider-board-sections.ts";
import { quotaLevel } from "../src/utils/quota-level.ts";
import { useFirstOpenLatch } from "../src/composables/useFirstOpenLatch.ts";
import type { Provider } from "../src/stores/provider-types.ts";
import type {
  OAuthAccountDetails,
  OAuthImportPreview,
  OAuthLoginTask,
} from "../src/stores/oauth-types.ts";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
async function settle() {
  for (let i = 0; i < 16; i++) await Promise.resolve();
  await nextTick();
}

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
  const events: unknown[][] = [];
  const app = renderer.createApp({
    setup() {
      state = component.setup(props, {
        expose() {},
        emit: (...args: unknown[]) => events.push(args),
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
  return { state, events, dispose };
}

function provider(id = "oauth-fixture"): Provider {
  return {
    identity: { id, name: id, remark: "" },
    auth: {
      credentialRevision: 1,
      mode: "accessToken",
      oauth: {
        vendor: "codex",
        email: "person@example.test",
        scopes: [],
        refreshPending: false,
        refreshError: null,
      },
    },
    capabilities: { subscription: null, availableModels: [] },
    automation: { refreshInterval: 0 },
    runtime: { enabled: true },
    actions: { oauthAccount: true },
  } as unknown as Provider;
}
const messages: string[] = [];
const shared = {
  "@lucide/vue": {},
  "../../stores/gateway": {
    useGatewayStore: () => ({
      status: null,
      openDrawer() {},
      openNodeLogs() {},
      openRoutePreview() {},
      resetCooldown: async () => {},
    }),
  },
  "../../stores/oauth-accounts": {
    useOAuthAccountStore: () => ({
      accounts: [],
      refreshAccount: async () => {},
    }),
  },
  "../../utils/provider-display": {
    providerDisplayLabel: (item: { identity?: { name?: string } }) => item?.identity?.name || "",
  },
  "../../api/transport.ts": { isWebHost: false },
  "../../utils/download": { downloadTextFile: () => {} },
  "@arco-design/web-vue": {
    Message: {
      error: (v: unknown) => messages.push(String(v)),
      info() {},
      success() {},
    },
  },
  "../../utils/quota-level": { quotaLevel },
  "../../utils/oauth-display": {
    oauthVendors: [],
    oauthVendorLabel: (v: string) => v,
    quotaNumber,
    managedModelCount,
    accountTimestamp: () => "",
  },
  "../../composables/provider-credential-dialogs": {
    confirmAction: async () => true,
  },
  /// 首次打开闸门只依赖 vue 的 watch，直接用真实实现即可。
  "../../composables/useFirstOpenLatch": { useFirstOpenLatch },
};

test("renewal confirmation cannot enable a replaced authorization", async (t) => {
  const confirmation = deferred<boolean>();
  const props = reactive({ provider: provider() });
  let writes = 0;
  let confirmations = 0;
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/oauth/OAuthAccountPanel.vue",
    {
      ...shared,
      "../../composables/provider-credential-dialogs": {
        confirmAction: () => {
          confirmations++;
          return confirmation.promise;
        },
      },
      "../../api/oauth-accounts": {
        getOAuthAccount: async () => ({ provider: props.provider }),
        setOAuthRenewal: async () => {
          writes++;
          return props.provider;
        },
      },
      "../../stores/providers": {
        useProviderStore: () => ({ upsertProvider() {} }),
      },
      "./AccountQuotaBar.vue": {},
      "../AgentCliIcon.vue": {},
      "./OAuthExportPanel.vue": {},
      "./OAuthCredentialEditor.vue": {},
    },
  );
  const { state } = mount(t, component, props);
  await settle();
  const enabling = state.renewalChanged(true);
  await state.renewalChanged(true);
  assert.equal(confirmations, 1);
  props.provider.auth.credentialRevision = 2;
  confirmation.resolve(true);
  await enabling;
  assert.equal(writes, 0);
  assert.equal(state.busy.value, false);
});

test("metadata drafts follow a background update until the user edits that field", async (t) => {
  const props = reactive({ provider: provider() });
  const writes: unknown[][] = [];
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/oauth/OAuthAccountPanel.vue",
    {
      ...shared,
      "../../api/oauth-accounts": {
        getOAuthAccount: async () => ({ provider: props.provider }),
        updateOAuthAccount: async (
          id: string,
          name: string,
          remark: string,
          interval: number,
        ) => {
          writes.push([id, name, remark, interval]);
          return {
            ...props.provider,
            identity: { ...props.provider.identity, name, remark },
            automation: { ...props.provider.automation, refreshInterval: interval },
          };
        },
      },
      "../../stores/providers": {
        useProviderStore: () => ({ upsertProvider() {} }),
      },
      "./AccountQuotaBar.vue": {},
      "../AgentCliIcon.vue": {},
      "./OAuthExportPanel.vue": {},
      "./OAuthCredentialEditor.vue": {},
    },
  );
  const { state } = mount(t, component, props);
  await settle();

  // 检查授权或云同步替换了卡片数据：未编辑的草稿要跟随，不能停在旧值。
  props.provider = {
    ...provider(),
    identity: { id: "oauth-fixture", name: "站点自报名", remark: "云端备注" },
    automation: { refreshInterval: 1800 },
  };
  await nextTick();
  assert.equal(state.name.value, "站点自报名");
  assert.equal(state.remark.value, "云端备注");
  assert.equal(state.interval.value, 1800);

  // 用户改过的备注属于当前草稿，后台再次更新名称时不能被一起覆盖。
  state.remark.value = "我的备注";
  props.provider = {
    ...props.provider,
    identity: { ...props.provider.identity, name: "再次刷新" },
  };
  await nextTick();
  assert.equal(state.name.value, "再次刷新");
  assert.equal(state.remark.value, "我的备注");

  await state.saveMetadata();
  assert.deepEqual(writes, [
    ["oauth-fixture", "再次刷新", "我的备注", 1800],
  ]);
});

function oauthLauncher(store: Record<string, any>) {
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/oauth/OAuthWorkspace.vue",
    {
      ...shared,
      "../../stores/oauth-accounts": { useOAuthAccountStore: () => store },
      "../../stores/providers": { useProviderStore: () => ({ providers: [] }) },
      "../../api/oauth-accounts": {
        startOAuthLogin: () => store.__started.promise,
      },
      "../AgentCliIcon.vue": {},
    },
  );
  return { default: component };
}
function launcherStore() {
  const started = deferred<OAuthLoginTask>();
  return {
    started,
    store: reactive<Record<string, any>>({
      visible: true,
      view: "add",
      providerId: null,
      taskId: null,
      tasks: {},
      close() {
        this.visible = false;
      },
      accept(task: OAuthLoginTask) {
        this.tasks[task.id] = task;
      },
      openTask(id: string) {
        this.taskId = id;
        this.view = "task";
        this.visible = true;
      },
      __started: started,
    }),
  };
}

test("authorization turns its own launcher into the live progress panel", async (t) => {
  const { store, started } = launcherStore();
  const { default: component } = oauthLauncher(store);
  const { state } = mount(t, component);
  const starting = state.start("codex");
  assert.equal(
    store.visible,
    true,
    "the launcher stays open instead of handing off to the task center",
  );
  assert.equal(store.view, "add");
  assert.equal(state.starting.value, "codex", "the clicked vendor shows progress");
  // A second click while the first start is pending never opens a second flow.
  await state.start("claude");
  started.resolve({ id: "task-fixture", vendor: "codex" } as OAuthLoginTask);
  await starting;
  assert.equal(store.view, "task");
  assert.equal(store.taskId, "task-fixture");
  assert.equal(state.starting.value, null);
});

test("a late authorization never replaces a panel opened in the meantime", async (t) => {
  const { store, started } = launcherStore();
  const { default: component } = oauthLauncher(store);
  const { state } = mount(t, component);
  const starting = state.start("codex");
  store.view = "import";
  started.resolve({ id: "task-fixture", vendor: "codex" } as OAuthLoginTask);
  await starting;
  assert.equal(store.view, "import", "a newer panel is never replaced");
  assert.equal(store.taskId, null);
  assert.equal(
    store.tasks["task-fixture"].id,
    "task-fixture",
    "the task is still recorded for the task center",
  );
});

test("an authorization that finishes after the launcher closed never reopens it", async (t) => {
  const { store, started } = launcherStore();
  const { default: component } = oauthLauncher(store);
  const { state } = mount(t, component);
  const starting = state.start("codex");
  store.visible = false;
  started.resolve({ id: "task-fixture", vendor: "codex" } as OAuthLoginTask);
  await starting;
  assert.equal(store.visible, false, "closing the launcher is final");
  assert.equal(state.starting.value, null, "busy state is released");
});

test("model counts distinguish an unread list from a successful empty list", () => {
  const account = provider();
  assert.equal(managedModelCount(account), null);
  account.capabilities.availableModels = ["fixture-model"];
  assert.equal(managedModelCount(account), 1);
  account.capabilities.availableModels = [];
  account.capabilities.availableModelsState = {
    updatedAt: "1900000000000",
    error: null,
    scope: "account",
    fallbackReason: null,
  };
  assert.equal(managedModelCount(account), 0);
});

test("account load ignores obsolete results and refresh timeout releases its busy state", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const first = deferred<OAuthAccountDetails>();
  const second = deferred<OAuthAccountDetails>();
  const props = reactive({ provider: provider("first") });
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/oauth/OAuthAccountPanel.vue",
    {
      ...shared,
      "../../api/oauth-accounts": {
        getOAuthAccount: (id: string) =>
          id === "first" ? first.promise : second.promise,
      },
      "../../stores/providers": {
        useProviderStore: () => ({
          refreshByIds: () =>
            withTimeout(new Promise(() => {}), 50, "fixture timeout"),
        }),
      },
      "./AccountQuotaBar.vue": {},
      "../AgentCliIcon.vue": {},
      "./OAuthExportPanel.vue": {},
      "./OAuthCredentialEditor.vue": {},
    },
  );
  const { state } = mount(t, component, props);
  props.provider = provider("second");
  await nextTick();
  second.resolve({ provider: props.provider } as OAuthAccountDetails);
  await settle();
  first.resolve({ provider: provider("first") } as OAuthAccountDetails);
  await settle();
  assert.equal(state.details.value.provider.identity.id, "second");
  assert.equal(state.loading.value, false);
  const refreshing = state.refresh();
  assert.equal(state.busy.value, true);
  t.mock.timers.tick(51);
  await refreshing;
  assert.equal(state.busy.value, false);
  assert.match(state.error.value, /fixture timeout/);
});

test("closing an import drops a late secret preview instead of attaching it to a new panel", async (t) => {
  const pending = deferred<OAuthImportPreview>();
  const discarded: string[] = [];
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/oauth/OAuthImportPanel.vue",
    {
      ...shared,
      "@tauri-apps/plugin-dialog": { open: async () => [] },
      "../../api/oauth-accounts": {
        previewOAuthImport: () => pending.promise,
        discardOAuthImport: async (token: string) => {
          discarded.push(token);
        },
      },
      "../../stores/providers": { useProviderStore: () => ({}) },
      "../AgentCliIcon.vue": {},
    },
  );
  const { state, dispose, events } = mount(t, component, {});
  state.text.value = "{}";
  const reading = state.readFiles(true);
  dispose();
  pending.resolve({ token: "late-preview", entries: [], errors: [] });
  await reading;
  assert.deepEqual(discarded, ["late-preview"]);
  assert.equal(state.preview.value, null);
  assert.deepEqual(events, []);
});

test("batch import schedules a refresh for every imported account", async (t) => {
  const refreshed: string[][] = [];
  const imported = [provider("first"), provider("second")];
  const preview = {
    token: "preview",
    entries: [
      { id: "one", duplicateId: null },
      { id: "two", duplicateId: null },
    ],
    errors: [],
  };
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/oauth/OAuthImportPanel.vue",
    {
      ...shared,
      "@tauri-apps/plugin-dialog": {},
      "../../api/oauth-accounts": {
        applyOAuthImport: async () => imported,
        discardOAuthImport: async () => {},
      },
      "../../stores/providers": {
        useProviderStore: () => ({
          upsertProviders() {},
          refreshByIds: async (ids: string[]) => {
            refreshed.push(ids);
          },
        }),
      },
      "../AgentCliIcon.vue": {},
    },
  );
  const { state } = mount(t, component, { initialPreview: preview });
  await state.importSelected();
  assert.equal(state.busy.value, false);
  assert.deepEqual(refreshed, [["first", "second"]]);
});

test("out-of-order task events cannot regress a completed login", () => {
  setActivePinia(createPinia());
  const { useOAuthAccountStore } = loadSource<{
    useOAuthAccountStore: () => any;
  }>("stores/oauth-accounts.ts", { pinia: { defineStore } });
  const store = useOAuthAccountStore();
  store.accept({ id: "task", phase: "completed", revision: 3 });
  store.accept({ id: "task", phase: "waiting", revision: 1 });
  assert.equal(store.tasks.task.phase, "completed");
});

test("the account card click still respects drag suppression", async (t) => {
  const opened: string[] = [];
  const suppressed = ref(true);
  const { useProviderWorkspaceController } = loadSource<{
    useProviderWorkspaceController: (options: any) => any;
  }>("composables/useProviderWorkspaceController.ts", {
    "@arco-design/web-vue": shared["@arco-design/web-vue"],
    "../utils/provider-actions": { providerNeedsCheckIn: () => false },
    "../utils/provider-liveness": { providerLivenessEnabled: () => false },
    "../utils/provider-board-sections": { providerBoardSection },
    "../stores/oauth-accounts": {
      useOAuthAccountStore: () => ({
        openAccount: (id: string) => opened.push(id),
      }),
    },
    "./useProviderCardTone": {
      useProviderCardTone: () => ({ providerIntermediateLabel: () => "" }),
    },
    "./useCardDragSort": {
      useCardDragSort: () => ({
        state: {},
        clickSuppressed: suppressed,
        orderedGroups: ref(new Map()),
        draggedItem: ref(null),
        overId: ref(null),
      }),
    },
  });
  const { state } = mount(t, {
    setup: () =>
      useProviderWorkspaceController({ providers: ref([]), settings: ref({}) }),
  });
  await state.handleProviderCardClick(provider());
  assert.deepEqual(opened, []);
  await state.handleProviderCardClick(provider());
  assert.deepEqual(opened, ["oauth-fixture"]);
});

test("quota labels use at most two decimals and grids stay separate", () => {
  assert.equal(quotaNumber(12.3456789), "12.35");
  assert.equal(quotaNumber(null), "—");
  assert.equal(quotaNumber(Number.NaN), "—");
  assert.equal(quotaPercent(23.456), "23.5");
  assert.equal(quotaPercent(47), "47");
  assert.equal(quotaPercent(null), "—");
  assert.equal(quotaResetLabel(1, 60_000), "已到重置时间");
  const oauth = provider();
  const station = {
    ...oauth,
    actions: { ...oauth.actions, oauthAccount: false },
  };
  assert.equal(providerBoardSection(oauth), "oauth");
  assert.equal(providerBoardSection(station), "station");
  // Liveness is an inline badge; it must not move a station into another grid.
  assert.equal(providerBoardSection({ ...station, liveness: { ...station.liveness, enabled: true } }), "station");
});


test("credential editor ignores a replaced account and releases saving after failure", async (t) => {
  const first = deferred<string>();
  const second = deferred<string>();
  const response = deferred<Provider>();
  const props = reactive({
    provider: provider("first"),
    visible: true,
  });
  const saved: unknown[][] = [];
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/oauth/OAuthCredentialEditor.vue",
    {
      ...shared,
      "../../api/oauth-accounts": {
        getOAuthCredential: (id: string) =>
          id === "first" ? first.promise : second.promise,
        replaceOAuthCredential: (...args: unknown[]) => {
          saved.push(args);
          return response.promise;
        },
      },
      "../ContentEditor.vue": {},
      "../FileEditorModal.vue": {},
    },
  );
  const { state } = mount(t, component, props);
  props.provider = provider("second");
  props.visible = false;
  await nextTick();
  props.visible = true;
  await nextTick();
  second.resolve('{"format":"balancehub-oauth"}');
  await settle();
  first.resolve('{"stale":true}');
  await settle();
  assert.equal(state.original.value, '{"format":"balancehub-oauth"}');
  assert.equal(state.loading.value, false);

  state.draft.value = '{"format":"balancehub-oauth","edited":true}';
  const saving = state.save();
  await settle();
  assert.equal(state.saving.value, true);
  assert.deepEqual(saved[0], [
    "second",
    '{"format":"balancehub-oauth","edited":true}',
    1,
  ]);
  response.reject(new Error("fixture credential failure"));
  await saving;
  assert.equal(state.saving.value, false);
  assert.match(state.error.value, /fixture credential failure/);
});
