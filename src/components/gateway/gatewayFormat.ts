import type {
  GatewayConfig,
  GatewayNodeHealth,
  GatewayRoutingGroup,
  GatewayRoutingStrategy,
  Provider,
} from "../../stores/provider-types";
import {
  providerCardStatusTone,
  providerCardTitle,
  providerProtocolLabel,
} from "../../utils/provider-display";

export const GATEWAY_STRATEGY_OPTIONS: {
  value: GatewayRoutingStrategy;
  label: string;
  hint: string;
}[] = [
  { value: "priority", label: "优先级顺序", hint: "按列表顺序优先，故障时切换下一站" },
  { value: "healthFirst", label: "健康度优先", hint: "综合测活成功率与延迟自动择优" },
  { value: "cheapest", label: "低成本优先", hint: "按已采集价目表优先低价健康节点" },
  { value: "roundRobin", label: "轮询分摊", hint: "在健康成员间轮流分发请求" },
  { value: "drain", label: "临期/余额消耗优先", hint: "优先消耗即将重置的订阅/OAuth 窗口额度，再清零星正余额，无限额留作兜底" },
];

export function cloneGatewayConfig(source?: GatewayConfig): GatewayConfig {
  const base = source ?? {
    enabled: false,
    bindHost: "127.0.0.1",
    port: 18765,
    apiKey: "",
    defaultGroupId: null,
    routingGroups: [],
    modelAliases: [],
    failover: {
      maxAttempts: 3,
      cooldown429Secs: 60,
      cooldown5xxSecs: 30,
      connectTimeoutSecs: 15,
      readTimeoutSecs: 180,
      skipZeroBalance: true,
      stickySessionTtlSecs: 300,
      notifyOnFailover: true,
      dailyBudgetUsd: null,
      budgetAction: "warnOnly",
      streamForNonStream: false,
      promptMasking: false,
    },
  };
  const copy = JSON.parse(JSON.stringify(base)) as GatewayConfig;
  if (typeof copy.failover.stickySessionTtlSecs !== "number") {
    copy.failover.stickySessionTtlSecs = 300;
  }
  if (typeof copy.failover.notifyOnFailover !== "boolean") {
    copy.failover.notifyOnFailover = true;
  }
  if (typeof copy.failover.streamForNonStream !== "boolean") {
    copy.failover.streamForNonStream = false;
  }
  if (typeof copy.failover.promptMasking !== "boolean") {
    copy.failover.promptMasking = false;
  }
  if (copy.failover.budgetAction !== "block" && copy.failover.budgetAction !== "warnOnly") {
    copy.failover.budgetAction = "warnOnly";
  }
  for (const group of copy.routingGroups) {
    if (typeof group.lightweightMaxChars !== "number" || group.lightweightMaxChars < 64) {
      group.lightweightMaxChars = 400;
    }
    if (group.lightweightModel === undefined) {
      group.lightweightModel = null;
    }
    if (group.dailyBudgetUsd === undefined) {
      group.dailyBudgetUsd = null;
    }
    for (const member of group.members) {
      if (typeof member.weight !== "number" || member.weight < 1) {
        member.weight = 1;
      }
      if (typeof member.maxConcurrency !== "number" || member.maxConcurrency < 0) {
        member.maxConcurrency = 0;
      }
      if (typeof member.maxRpm !== "number" || member.maxRpm < 0) {
        member.maxRpm = 0;
      }
    }
  }
  return copy;
}

export type GatewayPreviewProtocol =
  | "anthropicMessages"
  | "openaiChat"
  | "openaiResponses"
  | "geminiGenerate";

export function protocolLabel(protocol: string): string {
  if (protocol === "anthropic_messages" || protocol === "anthropicMessages") return "Anthropic";
  if (protocol === "openai_responses" || protocol === "openaiResponses") return "Responses";
  if (protocol === "openai_embeddings" || protocol === "openaiEmbeddings") return "Embeddings";
  if (protocol === "gemini_generate" || protocol === "geminiGenerate") return "Gemini";
  return "OpenAI";
}

export function normalizePreviewProtocol(protocol: string): GatewayPreviewProtocol {
  if (protocol === "anthropic_messages" || protocol === "anthropicMessages") {
    return "anthropicMessages";
  }
  if (protocol === "openai_responses" || protocol === "openaiResponses") {
    return "openaiResponses";
  }
  if (protocol === "gemini_generate" || protocol === "geminiGenerate") {
    return "geminiGenerate";
  }
  return "openaiChat";
}

export function inferPreviewProtocol(model: string): GatewayPreviewProtocol {
  const lower = model.trim().toLowerCase();
  if (/claude|anthropic/.test(lower)) return "anthropicMessages";
  if (/gemini/.test(lower)) return "geminiGenerate";
  if (/codex|(^|\/|-)(o1|o3|o4)($|-)/.test(lower)) return "openaiResponses";
  return "openaiChat";
}

export function formatObservedTtl(secs: number | null | undefined): string {
  if (secs == null || !Number.isFinite(secs) || secs <= 0) return "";
  if (secs >= 60) {
    return `${Math.floor(secs / 60)}m${secs % 60 > 0 ? `${secs % 60}s` : ""}`;
  }
  return `${secs}s`;
}

export function formatGatewayTime(ms: number): string {
  const date = new Date(ms);
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}:${String(date.getSeconds()).padStart(2, "0")}`;
}

export function formatBucketLabel(ms: number, windowHours: number | null): string {
  const date = new Date(ms);
  if (windowHours !== null && windowHours <= 48) {
    return `${String(date.getHours()).padStart(2, "0")}:00`;
  }
  return `${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
}

export function formatGatewayTokens(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) return "—";
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(2)}M`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return String(Math.round(value));
}

export function formatGatewayUsd(cost: number | null | undefined): string {
  if (cost == null || !Number.isFinite(cost) || cost <= 0) return "$0.0000";
  if (cost >= 1) return `$${cost.toFixed(2)}`;
  if (cost >= 0.01) return `$${cost.toFixed(3)}`;
  return `$${cost.toFixed(4)}`;
}

export function formatPercent(ratio: number): string {
  if (!Number.isFinite(ratio) || ratio <= 0) return "0%";
  return `${Math.min(100, ratio * 100).toFixed(1)}%`;
}

export function providerDisplayName(providers: Provider[], providerId: string): string {
  const found = providers.find((item) => item.identity.id === providerId);
  return found ? providerCardTitle(found) : providerId;
}

export function providerOptionLabel(provider: Provider): string {
  return `${providerCardTitle(provider)} (${providerProtocolLabel(provider)})`;
}

export function providerSummaryBadge(
  providers: Provider[],
  providerId: string,
): { text: string; tone: string } | null {
  const found = providers.find((item) => item.identity.id === providerId);
  if (!found) return { text: "已移除", tone: "error" };
  if (!found.runtime.enabled) return { text: "已停用", tone: "muted" };
  const tone = providerCardStatusTone(found);
  if (found.quota.unlimited) return { text: "无限额", tone };
  if (found.quota.known) {
    const sym = found.quota.currencySymbol || "$";
    return { text: `${sym}${found.quota.available.toFixed(2)}`, tone };
  }
  return { text: tone === "error" ? "异常" : "可用", tone };
}

export interface GatewayRouteHealthAudit {
  deadMembers: number;
  zeroBalanceMembers: number;
  cooledFrontMembers: number;
  totalIssues: number;
}

export function auditGatewayRoutingGroups(
  routingGroups: GatewayRoutingGroup[] | undefined,
  providers: Provider[],
  nodeHealth?: GatewayNodeHealth[],
): GatewayRouteHealthAudit {
  const byId = new Map(providers.map((p) => [p.identity.id, p]));
  const healthById = new Map((nodeHealth ?? []).map((item) => [item.providerId, item]));
  let deadMembers = 0;
  let zeroBalanceMembers = 0;
  let cooledFrontMembers = 0;
  for (const group of routingGroups ?? []) {
    if (!group.enabled) continue;
    let seenHealthyAfterCooled = false;
    let hasCooled = false;
    for (const member of group.members) {
      if (!member.enabled) continue;
      const provider = byId.get(member.providerId);
      if (!provider || !provider.runtime.enabled) {
        deadMembers += 1;
        continue;
      }
      if (provider.quota.known && !provider.quota.unlimited && provider.quota.available <= 0) {
        zeroBalanceMembers += 1;
        continue;
      }
      const live = healthById.get(member.providerId);
      if (live?.cooledRemainingSecs != null || provider.runtime.status === "error") {
        hasCooled = true;
      } else if (hasCooled) {
        seenHealthyAfterCooled = true;
      }
    }
    if (seenHealthyAfterCooled) {
      cooledFrontMembers += 1;
    }
  }
  const totalIssues = deadMembers + zeroBalanceMembers + cooledFrontMembers;
  return { deadMembers, zeroBalanceMembers, cooledFrontMembers, totalIssues };
}

export interface GatewayExceededGroupBudget {
  id: string;
  name: string;
  spent: number;
  limit: number;
}

export function listExceededGatewayGroupBudgets(
  routingGroups: GatewayRoutingGroup[] | undefined,
  groupSpend24h?: Record<string, number>,
): GatewayExceededGroupBudget[] {
  if (!routingGroups?.length || !groupSpend24h) return [];
  const exceeded: GatewayExceededGroupBudget[] = [];
  for (const group of routingGroups) {
    if (!group.enabled) continue;
    const limit = group.dailyBudgetUsd;
    if (typeof limit !== "number" || !Number.isFinite(limit) || limit <= 0) continue;
    const spent = groupSpend24h[group.id] ?? 0;
    if (spent >= limit) {
      exceeded.push({
        id: group.id,
        name: group.name || group.id,
        spent,
        limit,
      });
    }
  }
  return exceeded;
}

function escapeCsvCell(value: unknown): string {
  const raw = value == null ? "" : String(value);
  if (/[",\r\n]/.test(raw)) {
    return `"${raw.replace(/"/g, "\"\"")}"`;
  }
  return raw;
}

export function downloadGatewayCsv(
  filename: string,
  headers: string[],
  rows: unknown[][],
): void {
  const lines = [
    headers.map(escapeCsvCell).join(","),
    ...rows.map((row) => row.map(escapeCsvCell).join(",")),
  ];
  const blob = new Blob(["\uFEFF" + lines.join("\r\n")], {
    type: "text/csv;charset=utf-8;",
  });
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  document.body.appendChild(link);
  link.click();
  document.body.removeChild(link);
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
