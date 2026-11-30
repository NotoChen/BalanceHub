import type { AgentCliKind } from "./provider-types";

export interface AgentProjectReportRequest {
  consumerId: string;
  requestId: number;
}

export type AgentProjectProgressPhase = "scanning" | "finalizing";

export interface AgentProjectProgress {
  phase: AgentProjectProgressPhase;
  completed: number;
  total: number;
  message: string;
}

export interface AgentProjectMonth {
  /** 本机时区的自然月，格式为 YYYY-MM。 */
  month: string;
  sessions: number;
}

export interface AgentProjectAgent {
  cliKind: AgentCliKind;
  sessions: number;
  lastActivity: string | null;
}

export interface AgentProjectAccount {
  providerId: string;
  providerName: string;
  accountLabel: string;
  cliKind: AgentCliKind;
  sessions: number;
}

export interface AgentProject {
  workspaceIds: string[];
  path: string;
  sessions: number;
  undatedSessions: number;
  lastActivity: string | null;
  agents: AgentProjectAgent[];
  accounts: AgentProjectAccount[];
  /** 全部时间范围的自然月活动，按月份升序。 */
  activity: AgentProjectMonth[];
}

export interface AgentProjectReport {
  generatedAt: string;
  sessions: number;
  undatedSessions: number;
  /** 有来源或会话目录没能完整读取，或读取被中断；当前只包含实际读到的内容。 */
  partial: boolean;
  projects: AgentProject[];
  /** 全部项目按月汇总的会话活动，按月份升序。 */
  activity: AgentProjectMonth[];
  diagnostics: string[];
  accountRetentionDays: number;
}
