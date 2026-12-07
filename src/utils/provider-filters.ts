import { providerNeedsCheckIn } from "./provider-actions.ts";
import type { Provider } from "../stores/provider-types";
import {
  providerCardErrorLabel,
  providerCardStatusTone,
  providerHasNoAvailableBalance,
  providerProtocolLabel,
} from "./provider-display.ts";
import { planLabel } from "./oauth-display.ts";

export const providerFilters = [
  { value: "all", label: "全部", description: "全部中转站" },
  { value: "pinned", label: "已置顶", description: "手动置顶的常用中转站" },
  { value: "gateway", label: "网关节点", description: "已加入本地路由网关或处于网关冷却的中转站" },
  { value: "checkIn", label: "待签到", description: "尚未完成今日签到" },
  { value: "error", label: "异常", description: "同步或认证失败的中转站" },
  { value: "attention", label: "需关注", description: "异常、待同步或无余额" },
  {
    value: "newApi",
    label: providerProtocolLabel("newApi"),
    description: "NewAPI 中转站，包含 AnyRouter",
  },
  {
    value: "sub2Api",
    label: providerProtocolLabel("sub2Api"),
    description: "Sub2API 中转站",
  },
  { value: "api", label: "API Key", description: "通用 API Key 中转站" },
  { value: "oauth", label: "OAuth 账号", description: "官方账号授权" },
] as const;

export type ProviderFilter = (typeof providerFilters)[number]["value"];
export type ProviderFilterCounts = Record<ProviderFilter, number>;

export function providerMatchesFilter(
  provider: Provider,
  filter: ProviderFilter,
  pinnedIds?: ReadonlySet<string>,
  gatewayIds?: ReadonlySet<string>,
) {
  switch (filter) {
    case "all":
      return true;
    case "pinned":
      return Boolean(pinnedIds?.has(provider.identity.id));
    case "gateway":
      return Boolean(gatewayIds?.has(provider.identity.id));
    case "newApi":
    case "sub2Api":
    case "api":
    case "oauth":
      return provider.identity.protocol === filter;
    case "checkIn":
      return providerCardStatusTone(provider) === "warning" && providerNeedsCheckIn(provider);
    case "error":
      return providerCardStatusTone(provider) === "error";
    case "attention": {
      const tone = providerCardStatusTone(provider);
      // 待签到和需关注可以重叠，不能让卡片的签到提示掩盖无余额。
      return (
        tone !== "disabled" &&
        (tone === "error" ||
          tone === "pending" ||
          (provider.runtime.status === "warning" && Boolean(provider.runtime.errorMessage)) ||
          providerHasNoAvailableBalance(provider))
      );
    }
  }
}

export function countProviderFilters(
  providers: Provider[],
  pinnedIds?: ReadonlySet<string>,
  gatewayIds?: ReadonlySet<string>,
): ProviderFilterCounts {
  const counts: ProviderFilterCounts = {
    all: providers.length,
    pinned: 0,
    gateway: 0,
    checkIn: 0,
    error: 0,
    attention: 0,
    newApi: 0,
    sub2Api: 0,
    api: 0,
    oauth: 0,
  };
  for (const provider of providers) {
    for (const filter of providerFilters) {
      if (
        filter.value !== "all" &&
        providerMatchesFilter(provider, filter.value, pinnedIds, gatewayIds)
      ) {
        counts[filter.value]++;
      }
    }
  }
  return counts;
}

/** Search only user-visible provider metadata; credentials are intentionally excluded. */
/// 搜索字段的规范化结果按 provider 对象缓存。输入每个字符都会重新过滤全部
/// 卡片，模型列表动辄上百项；逐键重新 trim + 小写所有字段是纯浪费。运行期
/// 更新会整体替换 provider 对象，WeakMap 不会留下过期副本，也不阻止回收。
const searchableFieldCache = new WeakMap<Provider, string[]>();

function searchableProviderFields(provider: Provider): string[] {
  const cached = searchableFieldCache.get(provider);
  if (cached) return cached;
  const tone = providerCardStatusTone(provider);
  const fields = [
    provider.identity.name,
    provider.identity.remark,
    provider.identity.displayName,
    provider.identity.protocol,
    provider.protocolLabel,
    providerProtocolLabel(provider.identity.protocol),
    tone === "error" ? providerCardErrorLabel(provider) : "",
    tone === "disabled" ? "已停用" : "",
    provider.runtime.cooldownUntil ? "冷却" : "",
    provider.identity.baseUrl,
    ...provider.identity.backupUrls,
    provider.identity.username,
    provider.identity.userId,
    provider.auth.oauth?.email,
    provider.auth.oauth?.plan,
    provider.auth.oauth?.organizationName,
    provider.capabilities.subscription?.plan,
    /// The card shows the translated tier, so searching what is on screen has
    /// to match too.
    planLabel(provider.auth.oauth?.plan),
    planLabel(provider.capabilities.subscription?.plan),
    provider.auth.apiUser,
    ...provider.auth.apiKeyOptions.flatMap((option) => [
      option.localName,
      option.name,
    ]),
    provider.cli.preferredModel,
    provider.liveness.model,
    ...Object.values(provider.liveness.agentBaseUrls || {}),
    ...provider.capabilities.availableModels,
    ...provider.liveness.records.map((record) => record.model),
  ]
    .map((value) => value?.trim().toLocaleLowerCase())
    .filter((value): value is string => Boolean(value));
  searchableFieldCache.set(provider, fields);
  return fields;
}

export function providerMatchesSearch(provider: Provider, query: string) {
  const terms = query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean);
  if (terms.length === 0) {
    return true;
  }

  const searchableFields = searchableProviderFields(provider);
  return terms.every((term) =>
    searchableFields.some((field) => field.includes(term)),
  );
}
