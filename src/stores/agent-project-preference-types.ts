export type AgentProjectColor =
  | "red"
  | "orange"
  | "yellow"
  | "green"
  | "teal"
  | "blue"
  | "purple"
  | "pink"
  | "gray";

export interface AgentProjectPreference {
  hidden: boolean;
  color: AgentProjectColor | null;
  note: string;
  updatedAt: string;
}

export interface AgentProjectPreferences {
  schemaVersion: number;
  revision: number;
  /** 以项目工作目录为键。 */
  projects: Record<string, AgentProjectPreference>;
}

export interface AgentProjectPreferencePatch {
  hidden?: boolean;
  color?: AgentProjectColor;
  note?: string;
  clearColor?: boolean;
}

export interface AgentProjectPreferenceUpdateRequest {
  expectedRevision: number;
  path: string;
  patch: AgentProjectPreferencePatch;
}

export const agentProjectColors: {
  value: AgentProjectColor;
  label: string;
}[] = [
  { value: "red", label: "红" },
  { value: "orange", label: "橙" },
  { value: "yellow", label: "黄" },
  { value: "green", label: "绿" },
  { value: "teal", label: "青" },
  { value: "blue", label: "蓝" },
  { value: "purple", label: "紫" },
  { value: "pink", label: "粉" },
  { value: "gray", label: "灰" },
];
