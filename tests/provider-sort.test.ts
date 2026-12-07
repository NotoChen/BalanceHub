import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import test from "node:test";
import {
  sortProviders,
  summarizeProviderBoard,
  togglePinnedProviderId,
} from "../src/utils/provider-sort.ts";
import { providerNeedsAuthRepair } from "../src/utils/provider-display.ts";
import { modelSortPrice } from "../src/utils/model-price.ts";
import type { Provider } from "../src/stores/provider-types.ts";
import type { ModelMetadata } from "../src/api/model-catalog.ts";

function makeProvider(overrides: {
  id: string;
  name?: string;
  enabled?: boolean;
  status?: Provider["runtime"]["status"];
  available?: number;
  known?: boolean;
  unlimited?: boolean;
  currency?: string;
  canCheckIn?: boolean;
  checkedInToday?: boolean;
}): Provider {
  const enabled = overrides.enabled ?? true;
  const known = overrides.known ?? true;
  const unlimited = overrides.unlimited ?? false;
  return {
    protocolLabel: "NewAPI",
    displayLabel: overrides.name ?? overrides.id,
    visibleModels: [],
    identity: {
      id: overrides.id,
      name: overrides.name ?? overrides.id,
      remark: "",
      baseUrl: `https://${overrides.id}.example.com`,
      backupUrls: [],
      protocol: "newApi",
      username: "",
      userId: "",
      displayName: "",
    },
    auth: {
      mode: "accessToken",
      apiUser: "",
      apiKey: "",
      apiKeyOptions: [],
      accessToken: "",
      sessionCookie: "",
      loginUsername: "",
      loginPassword: "",
      credentials: { hasApiKey: false, hasAccessToken: false, hasSessionCookie: false, hasPassword: false },
      credentialRevision: 0,
      hasCredentials: true,
      oauth: null,
    },
    runtime: {
      enabled,
      status: overrides.status ?? "ok",
      errorMessage: overrides.status === "error" ? "请求失败" : "",
      cooldownUntil: null,
      cooldownReason: "",
      cooldownFailureKind: null,
      consecutiveFailures: 0,
    },
    quota: {
      available: overrides.available ?? 0,
      used: 0,
      known,
      totalKnown: known,
      unlimited,
      perUnit: 500000,
      displayType: overrides.currency === "¥" ? "CNY" : "USD",
      currencySymbol: overrides.currency ?? "$",
      currencyExchangeRate: 1,
      windows: [],
    },
    capabilities: {
      availableModels: [],
      availableModelsState: { scope: "key", updatedAt: null, error: null, fallbackReason: null },
      modelPerformance: null,
      pricing: null,
      subscription: null,
      capabilities: {
        quota: "supported",
        usage: "supported",
        requestLogs: "supported",
        models: "supported",
        checkIn: overrides.canCheckIn ? "supported" : "unsupported",
        accountManagement: "unsupported",
        invitation: "unsupported",
        apiKeys: "unsupported",
      },
      capabilityProbe: null,
    },
    automation: {
      lastSyncedAt: "2026-12-07T00:00:00Z",
      lastCheckedInAt: null,
      lastCheckInUser: "",
      refreshIntervalSecs: null,
      checkInEnabled: Boolean(overrides.canCheckIn),
      checkInAutoEnabled: false,
      checkInTime: null,
      autoShield: false,
    },
    cli: {
      preferredModel: "",
      preferredAgent: null,
      modelBindings: {},
      modelFilter: { include: [], exclude: [] },
    },
    liveness: {
      enabled: false,
      agent: null,
      model: "",
      records: [],
    },
    request: {
      endpoints: {},
      headers: {},
      proxyMode: "follow",
      proxyUrl: "",
    },
    actions: {
      oauthAccount: false,
      temporaryCli: false,
      apiKeyManagement: false,
      checkedInToday: Boolean(overrides.checkedInToday),
      models: { canSync: true, scope: "key", unavailableReason: null },
      checkIn: Boolean(overrides.canCheckIn),
    },
  } as unknown as Provider;
}

test("sortProviders keeps manual order and sinks disabled providers in sorted modes", () => {
  const low = makeProvider({ id: "low", name: "Beta", available: 5 });
  const high = makeProvider({ id: "high", name: "Alpha", available: 120 });
  const unlimited = makeProvider({ id: "unlim", name: "Gamma", unlimited: true });
  const broken = makeProvider({ id: "err", name: "Delta", status: "error", available: 10 });
  const disabled = makeProvider({ id: "off", name: "000-Disabled", enabled: false, available: 999 });

  const list = [low, disabled, broken, high, unlimited];

  assert.deepEqual(
    sortProviders(list, "manual").map((p) => p.identity.id),
    ["low", "off", "err", "high", "unlim"],
  );
  assert.deepEqual(
    sortProviders(list, "balanceDesc").map((p) => p.identity.id),
    ["unlim", "high", "err", "low", "off"],
  );
  assert.deepEqual(
    sortProviders(list, "balanceAsc").map((p) => p.identity.id),
    ["low", "err", "high", "unlim", "off"],
  );
  assert.deepEqual(
    sortProviders(list, "errorFirst").map((p) => p.identity.id),
    ["err", "low", "high", "unlim", "off"],
  );
  assert.deepEqual(
    sortProviders(list, "nameAsc").map((p) => p.identity.id),
    ["high", "low", "err", "unlim", "off"],
  );
  // 置顶站点在手动与自动排序中都优先浮在分组顶部。
  const pinned = togglePinnedProviderId(new Set<string>(), "low");
  assert.deepEqual(
    sortProviders(list, "balanceDesc", pinned).map((p) => p.identity.id),
    ["low", "unlim", "high", "err", "off"],
  );
  assert.deepEqual(
    sortProviders(list, "manual", togglePinnedProviderId(pinned, "unlim")).map((p) => p.identity.id),
    ["low", "unlim", "off", "err", "high"],
  );
});

test("providerNeedsAuthRepair flags auth, cookie, and shield errors on non-OAuth enabled providers", () => {
  const authBroken = makeProvider({ id: "a", status: "error" });
  authBroken.runtime.errorMessage = "HTTP 401: Cookie 会话已过期，请重新登录";
  assert.equal(providerNeedsAuthRepair(authBroken), true);

  const shieldBroken = makeProvider({ id: "b", status: "warning" });
  shieldBroken.runtime.errorMessage = "触发 Cloudflare 人机验证";
  assert.equal(providerNeedsAuthRepair(shieldBroken), true);

  const networkTimeout = makeProvider({ id: "c", status: "error" });
  networkTimeout.runtime.errorMessage = "连接超时，请检查网络";
  assert.equal(providerNeedsAuthRepair(networkTimeout), false);

  const disabledAuth = makeProvider({ id: "d", status: "error", enabled: false });
  disabledAuth.runtime.errorMessage = "HTTP 401 Unauthorized";
  assert.equal(providerNeedsAuthRepair(disabledAuth), false);
});

test("summarizeProviderBoard aggregates enabled balances by currency and counts statuses", () => {
  const summary = summarizeProviderBoard([
    makeProvider({ id: "a", available: 10, currency: "$" }),
    makeProvider({ id: "b", available: 25.5, currency: "$" }),
    makeProvider({ id: "c", available: 100, currency: "¥", status: "warning", canCheckIn: true }),
    makeProvider({ id: "d", unlimited: true }),
    makeProvider({ id: "e", status: "error", available: 50, currency: "$" }),
    makeProvider({ id: "f", enabled: false, available: 500, currency: "$" }),
  ]);

  assert.equal(summary.activeCount, 5);
  assert.equal(summary.disabledCount, 1);
  assert.equal(summary.errorCount, 1);
  assert.equal(summary.checkInCount, 1);
  assert.equal(summary.unlimitedCount, 1);
  assert.equal(summary.balanceLabels.length, 2);
  assert.ok(summary.balanceLabels.some((label) => label.includes("$") && label.includes("85.5")));
  assert.ok(summary.balanceLabels.some((label) => label.includes("¥") && label.includes("100")));
});

test("modelSortPrice resolves token input/output and per-request prices cleanly", () => {
  const tokenModel = {
    id: "gpt-4o",
    billing: "token",
    price: { input: 2.5, output: 10 },
    priceTiers: [],
    perRequest: null,
  } as unknown as ModelMetadata;
  assert.equal(modelSortPrice(tokenModel, "input"), 2.5);
  assert.equal(modelSortPrice(tokenModel, "output"), 10);

  const imageModel = {
    id: "dall-e-3",
    billing: "image",
    price: { input: null, output: null },
    priceTiers: [{ label: "1024", perRequest: 0.04, price: { input: null, output: null } }],
    perRequest: 0.08,
  } as unknown as ModelMetadata;
  assert.equal(modelSortPrice(imageModel, "input"), 0.04);
  assert.equal(modelSortPrice(undefined, "input"), null);
});

test("batch modal retryFailed and detail modal zero-stacking contracts hold", () => {
  const batchModal = readFileSync(
    fileURLToPath(new URL("../src/components/BatchOperationProgressModal.vue", import.meta.url)),
    "utf8",
  );
  assert.match(batchModal, /emit\('retryFailed'\)/);
  assert.match(batchModal, /重试失败项/);

  const detailModal = readFileSync(
    fileURLToPath(new URL("../src/components/ProviderDetailModal.vue", import.meta.url)),
    "utf8",
  );
  assert.match(detailModal, /function openSibling\(/);
  assert.match(detailModal, /async function copyDiagnostics\(/);
  const copyFn = detailModal.slice(
    detailModal.indexOf("async function copyDiagnostics("),
    detailModal.indexOf("function run("),
  );
  assert.doesNotMatch(copyFn, /apiKey|accessToken|sessionCookie|loginPassword/);

  const logsModal = readFileSync(
    fileURLToPath(new URL("../src/components/RequestLogsModal.vue", import.meta.url)),
    "utf8",
  );
  assert.match(logsModal, /quickFilterModel/);
  assert.match(logsModal, /quickFilterToken/);
  assert.match(logsModal, /copyPageLogsJson/);

  const aboutSection = readFileSync(
    fileURLToPath(new URL("../src/components/settings/SettingsAboutSection.vue", import.meta.url)),
    "utf8",
  );
  assert.match(aboutSection, /键盘快捷键/);
});
