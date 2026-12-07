import type { Provider } from "./provider-types";

export type OAuthVendor = "codex" | "claude" | "gemini" | "grok";
export type OAuthExportFormat =
  | "balanceHub"
  | "cpa"
  | "ccSwitch"
  | "newApi"
  | "sub2Api"
  | "magpie"
  | "native";
export interface OAuthCredential {
  vendor: OAuthVendor;
  idToken: string;
  accountId: string;
  subject: string;
  email: string;
  organizationId: string;
  organizationName: string;
  projectId: string;
  plan: string;
  scopes: string[];
  clientId: string;
  clientSecret: string;
  source: string;
  refreshOwner: string | null;
  refreshPending: boolean;
  refreshError: string | null;
  updatedAt: number | null;
}
/// One reading of a quota window's used percentage. The providers serve only
/// the current value, so the card draws the trend BalanceHub observed itself.
export interface AccountQuotaSample {
  /// Unix seconds when BalanceHub took the reading.
  at: number;
  usedPercent: number;
}
export interface AccountQuotaWindow {
  id: string;
  label: string;
  model: string | null;
  usedPercent: number | null;
  used: number | null;
  limit: number | null;
  unit: string | null;
  resetAt: number | null;
  windowSeconds: number | null;
  /// Readings carried across refreshes; empty until the account refreshes twice.
  history: AccountQuotaSample[];
}
export interface AccountSubscription {
  plan: string;
  organization: string;
  projectId: string;
  windows: AccountQuotaWindow[];
  credits: number | null;
  creditsUnit: string | null;
  creditsUnlimited: boolean;
  updatedAt: number | null;
  error: string | null;
}
export interface OAuthExportOption {
  format: OAuthExportFormat;
  label: string;
  available: boolean;
  reason: string | null;
  instructions: string;
  fileName: string;
}
export interface OAuthAccountDetails {
  provider: Provider;
  refreshable: boolean;
  renewalEnabledHere: boolean;
  renewalElsewhere: boolean;
  exportOptions: OAuthExportOption[];
}
export interface OAuthExportResult {
  provider: Provider;
  fileName: string;
  instructions: string;
  renewalPaused: boolean;
  warning: string | null;
}
/** 浏览器版导出：授权文本随响应返回，由当前浏览器下载。 */
export interface OAuthExportTextResult extends OAuthExportResult {
  content: string;
}
export interface OAuthImportFile {
  name: string;
  content: string;
}
export interface OAuthImportEntry {
  id: string;
  vendor: OAuthVendor;
  label: string;
  accountId: string;
  plan: string;
  source: string;
  expiresAt: number | null;
  refreshable: boolean;
  duplicateId: string | null;
}
export interface OAuthImportPreview {
  token: string;
  entries: OAuthImportEntry[];
  errors: string[];
}
export interface OAuthImportRequest {
  token: string;
  entryIds: string[];
  replaceExisting: boolean;
  manageRefresh: boolean;
}
export type OAuthLoginPhase =
  "starting" | "waiting" | "exchanging" | "completed" | "failed" | "canceled";
export interface OAuthLoginTask {
  updatedAt: number;
  id: string;
  revision: number;
  vendor: OAuthVendor;
  phase: OAuthLoginPhase;
  authorizationUrl: string | null;
  userCode: string | null;
  acceptsCallback: boolean;
  expiresAt: number;
  createdAt: number;
  message: string;
  providerId: string | null;
  canCancel: boolean;
  canRetrySave: boolean;
}
