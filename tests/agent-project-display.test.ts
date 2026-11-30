import assert from "node:assert/strict";
import test from "node:test";
import type { AgentProject } from "../src/stores/agent-project-types.ts";
import type { AgentProjectPreferences } from "../src/stores/agent-project-preference-types.ts";
import type { AgentRuntimeSession } from "../src/stores/provider-types.ts";
import type { AgentSessionRow } from "../src/stores/agent-session-types.ts";
import {
  agentProjectFolderPalette,
  defaultProjectColor,
  filterProjects,
  formatProjectNumber,
  latestResumableSession,
  normalizeProjectPath,
  projectActivityTotal,
  projectFolderColor,
  projectInitial,
  projectMonthSeries,
  projectName,
  projectPreference,
  projectRunningSessions,
  runningSessionsByPath,
  sortProjects,
} from "../src/utils/agent-project-display.ts";

function project(overrides: Partial<AgentProject> = {}): AgentProject {
  return {
    workspaceIds: ["ws-alpha"],
    path: "/work/alpha",
    sessions: 5,
    undatedSessions: 0,
    lastActivity: "2027-01-15T07:00:00+08:00",
    agents: [
      { cliKind: "codex", sessions: 3, lastActivity: null },
      { cliKind: "claudeCode", sessions: 2, lastActivity: null },
    ],
    accounts: [],
    activity: [{ month: "2027-01", sessions: 5 }],
    ...overrides,
  };
}

function preference(overrides: Record<string, unknown> = {}) {
  return {
    hidden: false,
    color: null,
    note: "",
    updatedAt: "",
    ...overrides,
  };
}

function preferences(
  overrides: Partial<AgentProjectPreferences> = {},
): AgentProjectPreferences {
  return {
    schemaVersion: 1,
    revision: 1,
    projects: {},
    ...overrides,
  };
}

function runtime(
  workdir: string,
  state = "busy",
  runtimeId = `runtime-${workdir}`,
): AgentRuntimeSession {
  return {
    runtimeId,
    workdir,
    state,
    actions: { canActivateTerminal: true },
  } as unknown as AgentRuntimeSession;
}

function row(
  sessionRef: string,
  role: "main" | "subagent",
  canResume: boolean,
): AgentSessionRow {
  return {
    sessionRef,
    role,
    runtimeIds: [],
    session: {
      canResume,
      title: sessionRef,
      updatedAt: "2027-01-15T07:00:00+08:00",
    },
  } as unknown as AgentSessionRow;
}

const now = Date.parse("2027-01-15T08:00:00+08:00");
const noRunning = new Map<string, AgentRuntimeSession[]>();

test("project paths normalize for matching without changing the display name", () => {
  assert.equal(normalizeProjectPath("/work/alpha/"), "/work/alpha");
  assert.equal(normalizeProjectPath("C:\\work\\alpha\\"), "C:/work/alpha");
  assert.equal(projectName("/work/alpha"), "alpha");
  assert.equal(projectName("C:\\work\\alpha\\"), "alpha");
  assert.equal(projectInitial("/work/项目名称"), "项目");
});

test("smart folders filter hidden projects and search notes", () => {
  const alpha = project();
  const beta = project({
    path: "/work/beta",
    workspaceIds: ["ws-beta"],
    sessions: 9,
    lastActivity: "2026-12-01T07:00:00+08:00",
    agents: [{ cliKind: "codex", sessions: 9, lastActivity: null }],
  });
  const gamma = project({
    path: "/work/gamma",
    workspaceIds: ["ws-gamma"],
    lastActivity: null,
  });
  const stored = preferences({
    projects: {
      "/work/alpha": preference({ note: "上线准备" }),
      "/work/beta": preference({ hidden: true }),
    },
  });
  const running = runningSessionsByPath([runtime("/work/alpha")]);
  const options = {
    query: "",
    smart: "all" as const,
    agent: "all" as const,
    runningByPath: running,
    now,
  };

  assert.deepEqual(
    filterProjects([alpha, beta, gamma], stored, options).map((item) => item.path),
    ["/work/alpha", "/work/gamma"],
  );
  assert.deepEqual(
    filterProjects([alpha, beta, gamma], stored, { ...options, smart: "hidden" }).map(
      (item) => item.path,
    ),
    ["/work/beta"],
  );
  assert.deepEqual(
    filterProjects([alpha, beta, gamma], stored, { ...options, smart: "running" }).map(
      (item) => item.path,
    ),
    ["/work/alpha"],
  );
  assert.deepEqual(
    filterProjects([alpha, beta, gamma], stored, { ...options, smart: "recent" }).map(
      (item) => item.path,
    ),
    ["/work/alpha"],
  );
  assert.deepEqual(
    filterProjects([alpha, beta, gamma], stored, { ...options, query: "上线" }).map(
      (item) => item.path,
    ),
    ["/work/alpha"],
  );
});

test("folder colors prefer an explicit color, then a stable path color", () => {
  const alpha = project();
  const beta = project({ path: "/work/beta", workspaceIds: ["ws-beta"] });
  const gamma = project({ path: "/work/gamma", workspaceIds: ["ws-gamma"] });
  const stored = preferences({
    projects: {
      "/work/alpha": preference({ color: "pink" }),
    },
  });
  assert.equal(
    projectFolderColor(alpha, projectPreference(stored, alpha.path)),
    "pink",
  );

  const fallback = projectFolderColor(
    gamma,
    projectPreference(stored, gamma.path),
  );
  assert.ok(agentProjectFolderPalette.includes(fallback));
  assert.equal(fallback, defaultProjectColor("/work/gamma"));
  assert.equal(defaultProjectColor("/work/gamma/"), fallback);
  assert.equal(defaultProjectColor("C:\\work\\gamma\\"), defaultProjectColor("C:/work/gamma"));
});

test("color filter matches the effective folder color, including defaults", () => {
  const alpha = project();
  const beta = project({ path: "/work/beta", workspaceIds: ["ws-beta"] });
  const betaColor = defaultProjectColor("/work/beta");
  const explicit = betaColor === "red" ? "blue" : "red";
  const stored = preferences({
    projects: { "/work/alpha": preference({ color: explicit }) },
  });
  const options = {
    query: "",
    smart: "all" as const,
    agent: "all" as const,
    runningByPath: noRunning,
    now,
  };
  assert.deepEqual(
    filterProjects([alpha, beta], stored, {
      ...options,
      color: explicit,
    }).map((item) => item.path),
    ["/work/alpha"],
  );
  assert.deepEqual(
    filterProjects([alpha, beta], stored, {
      ...options,
      color: betaColor,
    }).map((item) => item.path),
    ["/work/beta"],
  );
  assert.deepEqual(
    filterProjects([alpha, beta], stored, {
      ...options,
      color: "all",
    }).map((item) => item.path),
    ["/work/alpha", "/work/beta"],
  );
});

test("running sessions match the exact workdir and ignore ended runtimes", () => {
  const running = runningSessionsByPath([
    runtime("/work/alpha"),
    runtime("/work/beta/sub"),
    runtime("/work/gamma", "ended"),
    runtime("/work/delta", "idle", "runtime-idle"),
  ]);
  assert.equal(projectRunningSessions("/work/alpha", running).length, 1);
  assert.equal(projectRunningSessions("/work/beta", running).length, 0);
  assert.equal(projectRunningSessions("/work/beta/sub", running).length, 1);
  assert.equal(projectRunningSessions("/work/gamma", running).length, 0);
  assert.equal(projectRunningSessions("/work", running).length, 0);
  assert.equal(projectRunningSessions("/work/delta/", running).length, 1);
});

test("sorting pins running projects and falls back to a stable name order", () => {
  const alpha = project({ sessions: 5, lastActivity: "2027-01-15T07:00:00+08:00" });
  const beta = project({
    path: "/work/beta",
    sessions: 9,
    lastActivity: "2027-01-10T07:00:00+08:00",
  });
  const gamma = project({
    path: "/work/gamma",
    sessions: 1,
    lastActivity: "2028-01-10T07:00:00+08:00",
  });
  assert.deepEqual(
    sortProjects([alpha, beta, gamma], "sessions", noRunning).map((item) => item.path),
    ["/work/beta", "/work/alpha", "/work/gamma"],
  );
  assert.deepEqual(
    sortProjects([alpha, beta, gamma], "activity", noRunning).map((item) => item.path),
    ["/work/gamma", "/work/alpha", "/work/beta"],
  );
  assert.deepEqual(
    sortProjects([alpha, beta, gamma], "name", noRunning).map((item) => item.path),
    ["/work/alpha", "/work/beta", "/work/gamma"],
  );
  assert.deepEqual(
    sortProjects(
      [alpha, beta, gamma],
      "sessions",
      runningSessionsByPath([runtime("/work/gamma")]),
    ).map((item) => item.path),
    ["/work/gamma", "/work/beta", "/work/alpha"],
  );
});

test("activity series spans year boundaries and totals only the visible months", () => {
  const series = projectMonthSeries(
    [
      { month: "2026-02", sessions: 3 },
      { month: "2027-01", sessions: 5 },
    ],
    12,
    new Date("2027-01-15T12:00:00+08:00"),
  );
  assert.equal(series.length, 12);
  assert.equal(series[0].month, "2026-02");
  assert.equal(series[0].sessions, 3);
  assert.equal(series.at(-1)?.month, "2027-01");
  assert.equal(series.at(-1)?.sessions, 5);
  assert.equal(
    projectActivityTotal(
      [
        { month: "2026-02", sessions: 3 },
        { month: "2027-01", sessions: 5 },
      ],
      12,
      new Date("2027-01-15T12:00:00+08:00"),
    ),
    8,
  );
  assert.equal(
    projectActivityTotal([{ month: "2025-01", sessions: 9 }], 12, new Date("2027-01-15T12:00:00+08:00")),
    0,
  );
});

test("latest resumable session prefers a main session and falls back to subagents", () => {
  const rows = [
    row("native:sub", "subagent", true),
    row("native:main", "main", true),
    row("native:blocked", "main", false),
  ];
  assert.equal(latestResumableSession(rows)?.sessionRef, "native:main");
  assert.equal(
    latestResumableSession([row("native:sub", "subagent", true)])?.sessionRef,
    "native:sub",
  );
  assert.equal(latestResumableSession([row("native:blocked", "main", false)]), null);
});

test("display helpers format counts", () => {
  assert.equal(formatProjectNumber(9999), "9,999");
  assert.equal(formatProjectNumber(12000), "1.2万");
  assert.equal(formatProjectNumber(120000000), "1.2亿");
  assert.equal(projectPreference(null, "/work/alpha").hidden, false);
});
