import type { Provider, ProviderQuotaDisplay } from "../stores/provider-types";
import {
  formatQuotaValue,
  providerCardStatusTone,
  providerCardTitle,
  providerQuotaKnown,
  providerQuotaUnlimited,
} from "./provider-display.ts";
import { providerMatchesFilter } from "./provider-filters.ts";

export const providerSortOptions = [
  { value: "manual", label: "手动排序" },
  { value: "balanceDesc", label: "余额高到低" },
  { value: "balanceAsc", label: "余额低到高" },
  { value: "errorFirst", label: "异常优先" },
  { value: "nameAsc", label: "名称排序" },
] as const;

export type ProviderSortMode = (typeof providerSortOptions)[number]["value"];

const SORT_STORAGE_KEY = "balancehub.provider-sort-mode";

export function loadProviderSortMode(): ProviderSortMode {
  try {
    const raw = globalThis.localStorage?.getItem(SORT_STORAGE_KEY);
    if (providerSortOptions.some((option) => option.value === raw)) {
      return raw as ProviderSortMode;
    }
  } catch {
    // 忽略存储受限环境
  }
  return "manual";
}

export function saveProviderSortMode(mode: ProviderSortMode): void {
  try {
    globalThis.localStorage?.setItem(SORT_STORAGE_KEY, mode);
  } catch {
    // 忽略存储受限环境
  }
}

function balanceRankValue(provider: Provider): { group: number; value: number } {
  if (!provider.runtime.enabled) return { group: 3, value: 0 };
  if (providerQuotaUnlimited(provider)) return { group: 0, value: Number.POSITIVE_INFINITY };
  if (providerQuotaKnown(provider)) return { group: 1, value: provider.quota.available };
  return { group: 2, value: 0 };
}

function statusPriority(provider: Provider): number {
  const tone = providerCardStatusTone(provider);
  switch (tone) {
    case "error":
      return 0;
    case "warning":
      return 1;
    case "empty":
      return 2;
    case "pending":
      return 3;
    case "ok":
      return 4;
    case "disabled":
      return 5;
  }
}

/**
 * 按选定维度排序中转站列表。
 * `manual` 原样保留用户拖拽顺序；其他排序统一把停用站点沉底，并保持稳定次序。
 */
export function sortProviders(
  providers: readonly Provider[],
  mode: ProviderSortMode,
): Provider[] {
  if (mode === "manual") return [...providers];
  const indexed = providers.map((provider, index) => ({ provider, index }));
  indexed.sort((left, right) => {
    const leftEnabled = left.provider.runtime.enabled ? 0 : 1;
    const rightEnabled = right.provider.runtime.enabled ? 0 : 1;
    if (leftEnabled !== rightEnabled) return leftEnabled - rightEnabled;

    let diff = 0;
    if (mode === "balanceDesc") {
      const a = balanceRankValue(left.provider);
      const b = balanceRankValue(right.provider);
      diff = a.group !== b.group ? a.group - b.group : b.value - a.value;
    } else if (mode === "balanceAsc") {
      const a = balanceRankValue(left.provider);
      const b = balanceRankValue(right.provider);
      // 低余额优先：已知有限余额（group=1）最靠前，其次不限额（group=0），再其次未知（group=2）。
      const ascGroup = (group: number) => (group === 1 ? 0 : group === 0 ? 1 : group);
      const ga = ascGroup(a.group);
      const gb = ascGroup(b.group);
      diff = ga !== gb ? ga - gb : a.value - b.value;
    } else if (mode === "errorFirst") {
      diff = statusPriority(left.provider) - statusPriority(right.provider);
    } else if (mode === "nameAsc") {
      diff = providerCardTitle(left.provider).localeCompare(
        providerCardTitle(right.provider),
        "zh-CN",
        { numeric: true, sensitivity: "base" },
      );
    }
    return diff !== 0 ? diff : left.index - right.index;
  });
  return indexed.map((entry) => entry.provider);
}

export interface ProviderBoardSummary {
  activeCount: number;
  disabledCount: number;
  errorCount: number;
  checkInCount: number;
  unlimitedCount: number;
  balanceLabels: string[];
}

/** 统计看板全局摘要：仅汇总启用中、余额已知且非无限额的站点，按展示单位独立求和。 */
export function summarizeProviderBoard(
  providers: readonly Provider[],
): ProviderBoardSummary {
  let activeCount = 0;
  let disabledCount = 0;
  let errorCount = 0;
  let checkInCount = 0;
  let unlimitedCount = 0;
  const buckets = new Map<
    string,
    { total: number; display: ProviderQuotaDisplay }
  >();

  for (const provider of providers) {
    if (provider.runtime.enabled) activeCount++;
    else disabledCount++;

    if (providerMatchesFilter(provider, "error")) errorCount++;
    if (providerMatchesFilter(provider, "checkIn")) checkInCount++;

    if (!provider.runtime.enabled) continue;
    if (providerQuotaUnlimited(provider)) {
      unlimitedCount++;
      continue;
    }
    if (!providerQuotaKnown(provider)) continue;

    const displayType = provider.quota.displayType || "currency";
    const currencySymbol = provider.quota.currencySymbol || "$";
    const display: ProviderQuotaDisplay = {
      quotaDisplayType: displayType,
      currencySymbol,
    };
    const key =
      displayType.toLowerCase() === "tokens"
        ? "tokens"
        : `${displayType.toUpperCase()}:${currencySymbol}`;
    const current = buckets.get(key);
    if (current) {
      current.total += provider.quota.available;
    } else {
      buckets.set(key, {
        total: provider.quota.available,
        display,
      });
    }
  }

  const balanceLabels = [...buckets.values()].map((bucket) =>
    formatQuotaValue(bucket.total, bucket.display),
  );

  return {
    activeCount,
    disabledCount,
    errorCount,
    checkInCount,
    unlimitedCount,
    balanceLabels,
  };
}
