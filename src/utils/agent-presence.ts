import type { AgentInstallation } from "../stores/provider-types";

export type AgentPresenceTier = "running" | "installed" | "unavailable" | "notInstalled";

const PRESENCE_RANK: Record<AgentPresenceTier, number> = {
  running: 0,
  installed: 1,
  unavailable: 2,
  notInstalled: 3,
};

export interface AgentPresenceInput {
  runningCount?: number;
  installations?: readonly AgentInstallation[];
  selectedPath?: string | null;
  selectedVersion?: string | null;
  canLaunch?: boolean;
  hasConfiguredAssets?: boolean;
}

/**
 * 统一的 Agent 本机存在状态分级真源：
 * - running：存在已确认的活跃运行会话
 * - installed：检测到可用本机安装或可执行版本
 * - unavailable：检测到异常安装、显式配置路径或已有原生资产配置
 * - notInstalled：本机未检测到安装与配置，默认置灰并沉底展示
 */
export function agentPresenceTier(input: AgentPresenceInput): AgentPresenceTier {
  if ((input.runningCount ?? 0) > 0) return "running";
  const installations = input.installations ?? [];
  if (
    installations.some((item) => item.availability === "available")
    || input.canLaunch
    || Boolean(input.selectedVersion?.trim())
  ) {
    return "installed";
  }
  if (
    installations.length > 0
    || Boolean(input.selectedPath?.trim())
    || input.hasConfiguredAssets
  ) {
    return "unavailable";
  }
  return "notInstalled";
}

export function agentPresenceRank(tier: AgentPresenceTier): number {
  return PRESENCE_RANK[tier];
}

export function isAgentDetectedTier(tier: AgentPresenceTier): boolean {
  return tier !== "notInstalled";
}

export function sortByAgentPresence<T>(
  items: readonly T[],
  getTier: (item: T) => AgentPresenceTier,
): T[] {
  return items
    .map((item, index) => ({ item, index, rank: PRESENCE_RANK[getTier(item)] }))
    .sort((left, right) => left.rank - right.rank || left.index - right.index)
    .map(({ item }) => item);
}
