import {
  LOCAL_GATEWAY_PROVIDER_ID,
  type GatewayConfig,
  type GatewayStatus,
  type Provider,
} from "../stores/provider-types";

/**
 * 构造指向 BalanceHub 内置本地路由网关的虚拟 Provider，
 * 复用现有临时 CLI 启动器与工作区历史，不改写用户本机原生 CLI 配置文件。
 */
export function createVirtualGatewayProvider(
  status: GatewayStatus,
  config: GatewayConfig | null | undefined,
  providers: Provider[],
): Provider {
  const models = new Set<string>();
  for (const alias of config?.modelAliases ?? []) {
    const from = alias.from.trim();
    if (from) models.add(from);
  }
  for (const provider of providers) {
    if (!provider.runtime.enabled) continue;
    for (const model of provider.visibleModels?.length
      ? provider.visibleModels
      : provider.capabilities.availableModels) {
      const trimmed = model.trim();
      if (trimmed) models.add(trimmed);
    }
  }
  const availableModels = Array.from(models).sort();
  const baseUrl = status.baseUrl || `http://${status.bindHost}:${status.port}`;

  return {
    revision: 0,
    displayLabel: "BalanceHub 本地网关",
    protocolLabel: "本地路由网关",
    protocolDescription: "内置多中转站路由、粘性会话与故障转移网关",
    authModeLabel: "网关密钥",
    authModeDescription: "使用 BalanceHub 本机随机生成的网关密钥鉴权",
    identity: {
      id: LOCAL_GATEWAY_PROVIDER_ID,
      name: "BalanceHub 本地网关",
      baseUrl,
      protocol: "api",
      remark: "内置路由与故障转移",
      displayName: "BalanceHub 本地网关",
      username: "",
      userId: "",
      siteLogo: "",
      backupUrls: [],
    },
    auth: {
      oauth: null,
      mode: "apiKey",
      apiKey: status.apiKey,
      apiKeyTokenId: "",
      apiKeyOptions: [],
      accessToken: "",
      sessionCookie: "",
      apiUser: "",
      loginUsername: "",
      loginPassword: "",
      refreshToken: "",
    },
    quota: {
      available: 0,
      used: 0,
      known: false,
      totalKnown: false,
      scope: "token",
      unlimited: true,
      perUnit: 500000,
      displayType: "USD",
      currencySymbol: "$",
      currencyExchangeRate: 1,
      windows: [],
    },
    capabilities: {
      subscription: null,
      checkInKnown: true,
      checkInSupported: false,
      checkInAuthModes: [],
      apiKeyManagementKnown: true,
      apiKeyManagementSupported: false,
      invitationKnown: true,
      invitationSupported: false,
      inviteLink: "",
      probedAt: null,
      availableModels,
      availableModelsState: {
        scope: "apiKey",
        updatedAt: null,
        error: null,
        fallbackReason: null,
      },
      optional: [],
      pricing: {
        models: {},
        groups: {},
        group: "",
        groupPricing: {
          rateMultiplier: null,
          userRateMultiplier: null,
          peakRateEnabled: false,
          peakStart: "",
          peakEnd: "",
          peakRateMultiplier: null,
          longContextPricingEnabled: null,
        },
        source: "none",
        updatedAt: null,
        error: null,
      },
      performance: {
        models: {},
        windowStart: null,
        windowEnd: null,
        updatedAt: null,
        error: null,
      },
    },
    cli: {
      preferredModel: config?.modelAliases?.[0]?.from ?? "",
      agentModels: {},
    },
    automation: {
      refreshInterval: 0,
      checkInTime: "",
      checkInMethod: "auto",
      autoShield: false,
      turnstileMode: "auto",
      lastSyncedAt: null,
      lastCheckedInAt: null,
      lastCheckInUser: "",
      checkInRecords: [],
    },
    liveness: {
      useGlobal: true,
      enabled: false,
      agentBaseUrls: {},
      intervalMode: "fixed",
      interval: 60,
      randomMinInterval: 30,
      randomMaxInterval: 90,
      timeout: 30,
      model: "",
      promptMode: "fixed",
      fixedPrompt: "",
      promptCursor: 0,
      nextAt: null,
      records: [],
      runCount: 0,
      totalInputTokens: 0,
      totalOutputTokens: 0,
      totalTokens: 0,
      totalCostUsd: 0,
    },
    proxy: {
      mode: "noProxy",
      url: "",
    },
    notification: {
      mode: "disabled",
      channelIds: [],
    },
    runtime: {
      enabled: true,
      status: status.running ? "ok" : "warning",
      errorMessage: status.lastError,
    },
    request: {
      headers: [],
      authScheme: "bearer",
      endpoints: [],
    },
    quotaSpec: {
      url: "",
      method: "get",
      token: "",
      headers: [],
      balance: "",
      total: "",
      windows: [],
      perUnit: 0,
      currencySymbol: "$",
    },
    modelConfig: {
      modelsUrl: "",
      include: [],
      exclude: [],
      catalog: "",
      overrides: {},
    },
    visibleModels: availableModels,
    activeEndpoint: null,
    actions: {
      temporaryCli: true,
      defaultCliConfig: false,
      oauthAccount: false,
      appImports: [],
      accountManagement: false,
      editProfile: false,
      redeemCode: false,
      reauthenticate: false,
      checkIn: false,
      checkedInToday: false,
      apiKeyManagement: false,
      invitation: false,
      usage: false,
      requestLogs: false,
      announcements: false,
      refreshModelsOnly: false,
      models: {
        canSync: false,
        scope: "apiKey",
        unavailableReason: null,
      },
    },
  };
}
