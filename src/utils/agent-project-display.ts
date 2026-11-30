import type {
  AgentProject,
  AgentProjectMonth,
} from "../stores/agent-project-types";
import type {
  AgentProjectColor,
  AgentProjectPreference,
  AgentProjectPreferences,
} from "../stores/agent-project-preference-types";
import type { AgentCliKind, AgentRuntimeSession } from "../stores/provider-types";
import type { AgentSessionRow } from "../stores/agent-session-types";

export type AgentProjectViewMode = "wall" | "list" | "stage";
export type AgentProjectCardSize = "sm" | "md" | "lg";
export type AgentProjectSort = "activity" | "sessions" | "name";
export type AgentProjectSmartFolder = "all" | "running" | "recent" | "hidden";

export const emptyProjectPreference: AgentProjectPreference = Object.freeze({
  hidden: false,
  color: null,
  note: "",
  updatedAt: "",
});

export const agentProjectColorHex: Record<AgentProjectColor, string> = {
  red: "#e5484d",
  orange: "#f76b15",
  yellow: "#d9a12c",
  green: "#30a46c",
  teal: "#12a594",
  blue: "#3e63dd",
  purple: "#8e4ec6",
  pink: "#d6409f",
  gray: "#8b8d98",
};

/** 文件夹默认配色；gray 只用于用户显式选择，不参与自动分配。 */
export const agentProjectFolderPalette: AgentProjectColor[] = [
  "red",
  "orange",
  "yellow",
  "green",
  "teal",
  "blue",
  "purple",
  "pink",
];

/** 项目路径比较只用于匹配运行状态和筛选，不写回偏好文件的原始键。 */
export function normalizeProjectPath(path: string) {
  let normalized = path.trim().replace(/\\/g, "/");
  while (normalized.length > 1 && normalized.endsWith("/"))
    normalized = normalized.slice(0, -1);
  return normalized;
}

export function projectName(path: string) {
  const normalized = normalizeProjectPath(path);
  const index = normalized.lastIndexOf("/");
  const name = index >= 0 ? normalized.slice(index + 1) : normalized;
  return name || normalized || "未命名项目";
}

/** 卡片上的首字标识；保留两个字符，中文与 emoji 都按完整字符截取。 */
export function projectInitial(path: string) {
  const name = projectName(path);
  return [...name].slice(0, 2).join("").toUpperCase();
}

export function projectPreference(
  preferences: AgentProjectPreferences | null,
  path: string,
) {
  return preferences?.projects[path] ?? emptyProjectPreference;
}

/** 项目自己的颜色；未设置时由项目墙按路径稳定分配默认色。 */
export function projectAccentColor(preference: AgentProjectPreference) {
  return preference.color;
}

export function projectAccentValue(preference: AgentProjectPreference) {
  const color = projectAccentColor(preference);
  return color ? agentProjectColorHex[color] : null;
}

/**
 * 项目文件夹的最终颜色：显式颜色 > 按路径稳定分配的默认色。
 * 默认色让首次打开项目墙时每个文件夹就有辨识度，而不是一整面白卡。
 */
export function defaultProjectColor(path: string): AgentProjectColor {
  const normalized = normalizeProjectPath(path).toLocaleLowerCase();
  let hash = 2166136261;
  for (let index = 0; index < normalized.length; index += 1) {
    hash ^= normalized.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return agentProjectFolderPalette[(hash >>> 0) % agentProjectFolderPalette.length];
}

export function projectFolderColor(
  project: { path: string },
  preference: AgentProjectPreference,
): AgentProjectColor {
  return projectAccentColor(preference) ?? defaultProjectColor(project.path);
}

export function projectFolderAccent(
  project: { path: string },
  preference: AgentProjectPreference,
) {
  return agentProjectColorHex[projectFolderColor(project, preference)];
}

export function projectLastActivityMs(project: AgentProject) {
  const value = project.lastActivity;
  if (!value) return 0;
  const time = Date.parse(value);
  return Number.isNaN(time) ? 0 : time;
}

export function projectRelativeTime(value: string | null, now = Date.now()) {
  if (!value) return "无时间记录";
  const time = Date.parse(value);
  if (Number.isNaN(time)) return value;
  const difference = Math.max(0, now - time);
  const minutes = Math.floor(difference / 60_000);
  if (minutes < 1) return "刚刚";
  if (minutes < 60) return `${minutes} 分钟前`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} 小时前`;
  const days = Math.floor(hours / 24);
  if (days === 1) return "昨天";
  if (days < 7) return `${days} 天前`;
  const date = new Date(time);
  const nowDate = new Date(now);
  const dateLabel = `${date.getMonth() + 1}月${date.getDate()}日`;
  return date.getFullYear() === nowDate.getFullYear()
    ? dateLabel
    : `${date.getFullYear()}年${dateLabel}`;
}

export function projectMonthSeries(
  activity: AgentProjectMonth[] | undefined,
  count = 12,
  now = new Date(),
) {
  const byMonth = new Map(
    (activity ?? []).map((entry) => [entry.month, entry.sessions]),
  );
  const series: {
    month: string;
    label: string;
    fullLabel: string;
    sessions: number;
  }[] = [];
  for (let offset = count - 1; offset >= 0; offset -= 1) {
    const date = new Date(now.getFullYear(), now.getMonth() - offset, 1);
    const month = `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}`;
    series.push({
      month,
      label: `${date.getMonth() + 1}月`,
      fullLabel: `${date.getFullYear()}年${date.getMonth() + 1}月`,
      sessions: byMonth.get(month) ?? 0,
    });
  }
  return series;
}

export function projectActivityTotal(
  activity: AgentProjectMonth[] | undefined,
  months = 12,
  now = new Date(),
) {
  return projectMonthSeries(activity, months, now).reduce(
    (total, entry) => total + entry.sessions,
    0,
  );
}

export function formatProjectNumber(value: number) {
  const absolute = Math.abs(value);
  if (absolute >= 100_000_000)
    return `${(value / 100_000_000).toFixed(1).replace(/\.0$/, "")}亿`;
  if (absolute >= 10_000)
    return `${(value / 10_000).toFixed(1).replace(/\.0$/, "")}万`;
  return new Intl.NumberFormat("zh-CN").format(value);
}

export function projectRunningSessions(
  path: string,
  runningByPath: Map<string, AgentRuntimeSession[]>,
) {
  // 项目按工作目录精确聚合，运行状态也只按同一目录匹配；子目录会话属于
  // 子项目，不能同时点亮父项目，否则一整组卡片都会显示“运行中”。
  return runningByPath.get(normalizeProjectPath(path)) ?? [];
}

export function runningSessionsByPath(sessions: AgentRuntimeSession[]) {
  const running = new Map<string, AgentRuntimeSession[]>();
  for (const session of sessions) {
    if (!session.workdir) continue;
    if (!["starting", "busy", "idle"].includes(session.state)) continue;
    const key = normalizeProjectPath(session.workdir);
    const list = running.get(key) ?? [];
    list.push(session);
    running.set(key, list);
  }
  return running;
}

function projectSearchText(
  project: AgentProject,
  preference: AgentProjectPreference,
) {
  return [projectName(project.path), project.path, preference.note]
    .join("\n")
    .toLocaleLowerCase();
}

export interface ProjectFilterOptions {
  query: string;
  smart: AgentProjectSmartFolder;
  agent: AgentCliKind | "all";
  color?: AgentProjectColor | "all";
  runningByPath: Map<string, AgentRuntimeSession[]>;
  now?: number;
}

export function filterProjects(
  projects: AgentProject[],
  preferences: AgentProjectPreferences | null,
  options: ProjectFilterOptions,
) {
  const query = options.query.trim().toLocaleLowerCase();
  const now = options.now ?? Date.now();
  const recentThreshold = now - 7 * 24 * 60 * 60 * 1000;
  return projects.filter((project) => {
    const preference = projectPreference(preferences, project.path);
    if (options.smart === "hidden") {
      if (!preference.hidden) return false;
    } else if (preference.hidden) {
      return false;
    }
    if (
      options.smart === "running" &&
      projectRunningSessions(project.path, options.runningByPath).length === 0
    )
      return false;
    if (
      options.smart === "recent" &&
      projectLastActivityMs(project) < recentThreshold
    )
      return false;
    if (
      options.color &&
      options.color !== "all" &&
      projectFolderColor(project, preference) !== options.color
    )
      return false;
    if (
      options.agent !== "all" &&
      !project.agents.some((agent) => agent.cliKind === options.agent)
    )
      return false;
    if (query && !projectSearchText(project, preference).includes(query))
      return false;
    return true;
  });
}

function projectSortValue(
  project: AgentProject,
  sort: AgentProjectSort,
): number {
  if (sort === "sessions") return project.sessions;
  return projectLastActivityMs(project);
}

export function sortProjects(
  projects: AgentProject[],
  sort: AgentProjectSort,
  runningByPath: Map<string, AgentRuntimeSession[]>,
) {
  return [...projects].sort((left, right) => {
    const leftRunning = projectRunningSessions(left.path, runningByPath).length;
    const rightRunning = projectRunningSessions(right.path, runningByPath).length;
    if (Boolean(leftRunning) !== Boolean(rightRunning))
      return Number(Boolean(rightRunning)) - Number(Boolean(leftRunning));
    if (sort === "name")
      return projectName(left.path).localeCompare(projectName(right.path), "zh-CN");
    const difference = projectSortValue(right, sort) - projectSortValue(left, sort);
    return (
      difference ||
      projectName(left.path).localeCompare(projectName(right.path), "zh-CN") ||
      left.path.localeCompare(right.path)
    );
  });
}

export function projectAgentCounts(projects: AgentProject[]) {
  const counts = new Map<AgentCliKind, number>();
  for (const project of projects)
    for (const agent of project.agents)
      counts.set(agent.cliKind, (counts.get(agent.cliKind) ?? 0) + 1);
  return counts;
}

/** 详情里的“继续”只选择主会话，避免把子 Agent 当成项目入口。 */
export function latestResumableSession(rows: AgentSessionRow[]) {
  const resumable = rows.filter((row) => row.session.canResume);
  return (
    resumable.find((row) => row.role === "main") ?? resumable[0] ?? null
  );
}
