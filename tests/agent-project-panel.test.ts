import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { createRenderer, nextTick, reactive, ref } from "vue";
import { useNowClock } from "../src/composables/useNowClock.ts";
import { loadSource } from "./helpers/load-source.ts";
import type {
  AgentProjectReport,
  AgentProjectReportRequest,
  AgentProjectProgress,
} from "../src/stores/agent-project-types.ts";
import type { AgentProjectPreferences } from "../src/stores/agent-project-preference-types.ts";
import * as projectDisplay from "../src/utils/agent-project-display.ts";

type SetupComponent = {
  setup: (props: any, context: any) => Record<string, any>;
};

function mount(t: TestContext, component: SetupComponent, props: any) {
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
  for (let index = 0; index < 30; index += 1) await Promise.resolve();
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

function preferences(): AgentProjectPreferences {
  return {
    schemaVersion: 1,
    revision: 4,
    projects: {},
  };
}

function projectReport(
  overrides: Partial<AgentProjectReport> = {},
): AgentProjectReport {
  return {
    generatedAt: "2027-01-15T08:00:00+08:00",
    sessions: 5,
    undatedSessions: 1,
    partial: false,
    projects: [
      {
        workspaceIds: ["ws-alpha", "ws-alpha-wsl"],
        path: "/work/alpha",
        sessions: 5,
        undatedSessions: 1,
        lastActivity: "2027-01-15T07:00:00+08:00",
        agents: [
          { cliKind: "codex", sessions: 3, lastActivity: null },
          { cliKind: "claudeCode", sessions: 2, lastActivity: null },
        ],
        accounts: [
          {
            providerId: "alpha",
            providerName: "Alpha",
            accountLabel: "demo",
            cliKind: "codex",
            sessions: 3,
          },
        ],
        activity: [{ month: "2027-01", sessions: 5 }],
      },
    ],
    activity: [{ month: "2027-01", sessions: 5 }],
    diagnostics: [],
    accountRetentionDays: 7,
    ...overrides,
  };
}

function panelProps(active = true) {
  return {
    active,
    providers: [],
    installations: [],
    cliRuntime: { agents: [] },
    runtimeSnapshot: { sessions: [] },
    activatingId: null,
  };
}

function panel(
  t: TestContext,
  bindings: Record<string, unknown> = {},
  props: Record<string, unknown> = panelProps(),
) {
  const query = ref("");
  const navigation = reactive({
    query,
    agentFilter: null as string | null,
    selectAgent(value: string | null) {
      this.agentFilter = value;
    },
  });
  const drawerSessions = reactive({
    rows: [],
    loading: false,
    error: "",
    hasMore: false,
    loadingMore: false,
    scope: null,
    loadMore() {},
    refresh() {},
  });
  const { default: component } = loadSource<{ default: SetupComponent }>(
    "components/agent-workspace/AgentProjectPanel.vue",
    {
      pinia: { storeToRefs: () => ({ query }) },
      "../../stores/agent-workspace": {
        useAgentWorkspaceStore: () => navigation,
      },
      "../../utils/provider-sort": {
        loadPinnedProviderIds: () => new Set<string>(),
      },
      "../../utils/provider-display": {
        providerCardStatusTone: () => "ok",
      },
      "../../stores/gateway": {
        useGatewayStore: () => ({ status: null, setStatus() {} }),
      },
      "../../stores/settings": {
        useSettingsStore: () => ({ settings: {} }),
      },
      "../../api/gateway": {
        startGateway: async () => null,
      },
      "../../utils/gatewayProvider": {
        createVirtualGatewayProvider: () => ({}),
      },
      "../../utils/promise-timeout": {
        withTimeout: async <T,>(promise: Promise<T>) => promise,
      },
      "./AgentProjectContextMenu.vue": {
        default: {},
      },
      "../../stores/agent-project-preference-types": {
        agentProjectColors: [],
      },
      "../../utils/agent-project-display": projectDisplay,
      "../../stores/agent-session-resume": {
        useAgentSessionResumeStore: () => ({ isReserved: () => false }),
      },
      "../../composables/useAgentSessions": {
        useAgentSessions: () => drawerSessions,
      },
      "../../composables/useNowClock": {
        useNowClock,
      },
      "../../api/agent-projects": {
        getAgentProjects: async () => projectReport(),
        getAgentProjectPreferences: async () => preferences(),
        updateAgentProjectPreference: async () => preferences(),
      },
      "../../api/agent-sessions": {
        cancelAgentSessionQuery: async () => {},
        getAgentSessionScope: async () => ({
          revision: "scope-revision",
          workspaces: [],
        }),
        queryAgentSessions: async () => ({
          items: [],
          scopeRevision: "scope-revision",
          snapshotId: "snapshot",
          nextCursor: null,
          scanPending: false,
          loadedCount: 0,
          total: 0,
          agentCounts: [],
          sourceStates: [],
          workspaces: [],
          parentUpdates: [],
        }),
      },
      "@arco-design/web-vue": {
        Message: { info() {}, error() {}, warning() {}, success() {} },
        Modal: { confirm() {} },
      },
      "@lucide/vue": {
        AlertTriangle: {},
        Check: {},
        ChevronLeft: {},
        ChevronRight: {},
        Copy: {},
        EyeOff: {},
        Folder: {},
        FolderInput: {},
        FolderOpen: {},
        GalleryHorizontalEnd: {},
        LayoutGrid: {},
        List: {},
        MessageSquare: {},
        Play: {},
        RefreshCw: {},
        SearchX: {},
        Star: {},
        X: {},
      },
      "./AgentProjectCard.vue": {},
      "./AgentProjectDetail.vue": {},
      "./AgentProjectSidebar.vue": {},
      "./AgentSessionResumeModal.vue": {},
      "../../styles/modules/agent-board.css": {},
      "../../styles/modules/agent-project.css": {},
      "../../utils/promise-timeout": {
        withTimeout: (promise: Promise<unknown>) => promise,
      },
      ...bindings,
    },
  );
  return mount(t, component, props);
}

test("project page loads the aggregate for the active workspace", async (t) => {
  const requests: AgentProjectReportRequest[] = [];
  const { state } = panel(t, {
    "../../api/agent-projects": {
      getAgentProjects: async (request: AgentProjectReportRequest) => {
        requests.push(request);
        return projectReport();
      },
      getAgentProjectPreferences: async () => preferences(),
    },
  });
  await settle();
  assert.equal(requests.length, 1);
  assert.deepEqual(Object.keys(requests[0]).sort(), [
    "consumerId",
    "requestId",
  ]);
  assert.ok(requests[0].consumerId);
  assert.equal(state.loading.value, false);
  assert.equal(state.report.value.projects[0].path, "/work/alpha");
  assert.equal(state.visibleProjects.value.length, 1);
  assert.equal(state.report.value.sessions, 5);
  assert.equal(state.report.value.projects[0].sessions, 5);

  state.openProject(state.report.value.projects[0]);
  assert.equal(state.selectedProject.value.path, "/work/alpha");
  assert.equal(state.drawerActive.value, true);
});

test("a partial scan explains the gap and lists deduplicated diagnostics", async (t) => {
  const { state } = panel(t, {
    "../../api/agent-projects": {
      getAgentProjects: async () =>
        projectReport({
          partial: true,
          diagnostics: ["Codex：会话目录不可读", "Codex：会话目录不可读"],
        }),
      getAgentProjectPreferences: async () => preferences(),
    },
  });
  await settle();
  assert.equal(state.notice.value.title, "项目列表尚未完整");
  assert.match(state.notice.value.detail, /没能完整读取/);
  assert.deepEqual(state.noticeDiagnostics.value, ["Codex：会话目录不可读"]);
});

test("project page shows scan progress while the report is loading", async (t) => {
  const pending = deferred<AgentProjectReport>();
  const { state } = panel(t, {
    "../../api/agent-projects": {
      getAgentProjects: (
        _request: AgentProjectReportRequest,
        onProgress?: (progress: AgentProjectProgress) => void,
      ) => {
        onProgress?.({
          phase: "scanning",
          completed: 1,
          total: 2,
          message: "已扫描 1/2 个来源",
        });
        return pending.promise;
      },
      getAgentProjectPreferences: async () => preferences(),
    },
  });
  await settle();
  assert.equal(state.loading.value, true);
  assert.equal(state.progress.value.message, "已扫描 1/2 个来源");
  assert.equal(state.progressPercent.value, 50);

  pending.resolve(projectReport());
  await settle();
  assert.equal(state.loading.value, false);
  assert.equal(state.report.value.projects.length, 1);
});

test("leaving the project page closes the teleported detail drawer", async (t) => {
  const props = reactive(panelProps());
  const { state } = panel(t, {}, props);
  await settle();
  state.openProject(state.report.value.projects[0]);
  assert.equal(state.drawerActive.value, true);

  props.active = false;
  await settle();
  assert.equal(state.selectedProject.value, null);
  assert.equal(state.drawerActive.value, false);
});

test("leaving the project page cancels the scan and drops its late result", async (t) => {
  const pending = deferred<AgentProjectReport>();
  const cancelled: { consumerId: string; requestId: number }[] = [];
  const props = reactive(panelProps());
  const { state } = panel(
    t,
    {
      "../../api/agent-projects": {
        getAgentProjects: () => pending.promise,
        getAgentProjectPreferences: async () => preferences(),
      },
      "../../api/agent-sessions": {
        cancelAgentSessionQuery: async (request: {
          consumerId: string;
          requestId: number;
        }) => {
          cancelled.push(request);
        },
      },
    },
    props,
  );
  await settle();
  assert.equal(state.loading.value, true);

  props.active = false;
  await settle();
  assert.equal(state.loading.value, false);
  assert.equal(state.report.value, null);
  assert.equal(cancelled.length, 1);
  assert.equal(cancelled[0].requestId, 1);

  pending.resolve(projectReport());
  await settle();
  assert.equal(state.report.value, null);
});

test("a failed report cancels the backend scan and releases the busy state", async (t) => {
  const cancelled: { consumerId: string; requestId: number }[] = [];
  const { state } = panel(t, {
    "../../api/agent-projects": {
      getAgentProjects: async () => {
        throw new Error("项目统计超时");
      },
      getAgentProjectPreferences: async () => preferences(),
    },
    "../../api/agent-sessions": {
      cancelAgentSessionQuery: async (request: {
        consumerId: string;
        requestId: number;
      }) => {
        cancelled.push(request);
      },
    },
  });
  await settle();
  assert.equal(state.loading.value, false);
  assert.equal(state.reportError.value, "项目统计超时");
  assert.equal(cancelled.length, 1);
  assert.equal(cancelled[0].requestId, 1);
});
