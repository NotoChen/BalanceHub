import { invoke, isWebHost, type Channel } from "./transport.ts";
import type { AgentConfigurationEdit } from "../stores/agent-configuration-types";
import type {
  AppSettings,
  CliRuntimeSnapshot,
  CliEnvironmentProbeResult,
  TerminalEnvironmentProbeResult,
  ProviderModelSyncResult,
  AgentCliKind,
  Provider,
  ProviderProtocolDescriptor,
  ProviderApiKeyOption,
  ProviderApiKeyPatch,
  ProviderApiKeyEditorContext,
  ProviderAccountMutationResult,
  ProviderCapabilityProbeResult,
  ProviderCheckInRecordsResult,
  ProviderCheckInPolicyPreview,
  ProviderCredentialCompletionResult,
  ProviderConnectionTestResult,
  ProviderInput,
  ProviderSaveOptions,
  ProviderSaveResult,
  ProviderProtocolDetectionResult,
  ProviderRemovalResult,
  ProviderRequestLogsQuery,
  ProviderRequestLogsResult,
  ProviderSiteProbeResult,
  ProviderUsageOverview,
  ProviderUsageSummary,
  TemporaryCliInstance,
  TemporaryCliLaunchInput,
  TemporaryCliLaunchPreview,
  TemporaryCliLaunchResult,
  TemporaryCliPreference,
  SiteAnnouncementsSnapshot,
  Workspace,
  WorkspaceDirectoryListing,
  AgentEnvironmentInventory,
  AgentAssetReadResult,
  AgentAssetReadRequest,
  AgentAssetOpenRequest,
  AgentAssetOpenTarget,
  AgentAssetAccessRisk,
  AgentAssetPlanRequest,
  AgentAssetApplyRequest,
  AgentAssetPlan,
  AgentAssetOperation,
  AgentHookInspection,
  AgentHookMutation,
  AgentHookPlan,
  AgentRuntimeSnapshot,
} from "../stores/providers";

export interface AppData {
  revision: number;
  schemaVersion: number;
  providers: Provider[];
  providerProtocols: ProviderProtocolDescriptor[];
  settings: AppSettings;
  workspaces: Workspace[];
  temporaryCliPreferences: TemporaryCliPreference[];
  temporaryCliProfiles: import("../stores/temporary-cli-settings-types").TemporaryCliProfile[];
  loginAccounts: import("../stores/provider-types").LoginAccount[];
}

export interface RefreshResult {
  updatedProviders: Provider[];
}

export interface NotificationDeliveryResult {
  channelId: string;
  channelName: string;
  channelKind: AppSettings["notificationChannels"][number]["kind"];
  ok: boolean;
  message: string;
}

export interface NotificationSendResult {
  sentCount: number;
  results: NotificationDeliveryResult[];
}

export interface AppDataTransferResult {
  path: string;
  schemaVersion: number;
  providerCount: number;
}

export interface AppDataImportResult {
  data: AppData;
  transfer: AppDataTransferResult;
}

export interface AppUpdateInfo {
  currentVersion: string;
  version: string;
  date?: string | null;
  body?: string | null;
  rawJson?: Record<string, unknown> | null;
}

export type AppUpdateDownloadEvent =
  | { event: "Started"; data: { contentLength?: number | null } }
  | { event: "Progress"; data: { chunkLength: number } }
  | { event: "Verifying" }
  | { event: "Installing" }
  | { event: "Finished" };

export function loadAppData() {
  return invoke<AppData>("load_app_data");
}

/// 定点刷新若干张卡片：只带站点视图和当前快照版本，不含设置、工作区等整份配置。
export interface ProviderViewsSnapshot {
  revision: number;
  providers: Provider[];
}

export function loadProviderViews(ids: string[]) {
  return invoke<ProviderViewsSnapshot>("load_provider_views", { ids });
}

export function hostPlatform() {
  return invoke<string>("host_platform");
}

/** 桌面窗口退出守卫：前端把「是否有需要提示的后台任务」同步给 Rust。 */
export function setAppRunningTasks(active: boolean) {
  return invoke<null>("set_app_running_tasks", { active });
}

/** 用户在退出确认中确认后调用；服务端没有窗口退出，不会实现这个命令。 */
export function quitApp() {
  return invoke<null>("quit_app");
}

/** 浏览器版按新标签页打开；桌面版交给系统默认浏览器。 */
function openInBrowser(url: string) {
  const opened = window.open(url, "_blank", "noopener,noreferrer");
  if (!opened) return Promise.reject("浏览器拦截了新标签页，请允许弹出窗口");
  return Promise.resolve();
}

export function openProjectRepository() {
  const url = "https://github.com/NotoChen/BalanceHub";
  return isWebHost ? openInBrowser(url) : invoke<void>("open_project_repository");
}

/** 打开 Agent 文档、站点公告等外部内容里的链接，由 Rust 校验并交给系统浏览器。 */
export function openExternalLink(url: string) {
  return isWebHost ? openInBrowser(url) : invoke<void>("open_external_link", { url });
}

export function openLogDirectory() {
  return invoke<void>("open_log_directory");
}

export function openDataDirectory() {
  return invoke<void>("open_data_directory");
}

export function openConfigDirectory() {
  return invoke<void>("open_config_directory");
}

export function openLocalDirectory(path: string) {
  if (isWebHost) {
    return Promise.reject(new Error("当前网页环境不支持打开本机文件管理器"));
  }
  return invoke<void>("open_local_directory", { path });
}

export function checkAppUpdate() {
  return invoke<AppUpdateInfo | null>("check_app_update");
}

export function installAppUpdate(onEvent: Channel<AppUpdateDownloadEvent>) {
  return invoke<void>("install_app_update", { onEvent });
}

export function cancelAppUpdate() {
  return invoke<void>("cancel_app_update");
}

export function clearPendingAppUpdate() {
  return invoke<void>("clear_pending_app_update");
}

export function cancelVisibleRelaunch() {
  return invoke<void>("cancel_visible_relaunch");
}

export function saveProvider(input: ProviderInput, options: ProviderSaveOptions = {}) {
  return invoke<ProviderSaveResult>("save_provider", { input, options });
}

export function previewProviderCheckInPolicy(input: ProviderInput) {
  return invoke<ProviderCheckInPolicyPreview>("preview_provider_check_in_policy", { input });
}

export function removeProvider(id: string) {
  return invoke<ProviderRemovalResult>("remove_provider", { id });
}

export function reorderProviders(ids: string[]) {
  return invoke<string[]>("reorder_providers", { ids });
}

export function saveSettings(settings: AppSettings, expected: AppSettings) {
  return invoke<AppSettings>("save_settings", { settings, expected });
}

export function sendAppNotification(
  settings: AppSettings,
  title: string,
  markdown: string,
  ignoreSwitch = false,
  provider?: Provider,
) {
  return invoke<NotificationSendResult>("send_app_notification", {
    settings,
    provider: provider ?? null,
    title,
    markdown,
    ignoreSwitch,
  });
}

export function exportAppData(path: string) {
  return invoke<AppDataTransferResult>("export_app_data", { path });
}

export function importAppData(path: string) {
  return invoke<AppDataImportResult>("import_app_data", { path });
}

/** 浏览器版：配置以文本下载 / 上传，不经过本机路径。 */
export function exportAppDataJson() {
  return invoke<string>("export_app_data_json");
}

export function importAppDataJson(text: string) {
  return invoke<AppDataImportResult>("import_app_data_json", { text });
}

/** 启动读取失败时，用同目录最近的自动备份原地恢复（损坏文件由后端保留）。 */
export function restoreLatestBackup() {
  return invoke<AppDataImportResult>("restore_latest_backup");
}

/** 开发版专用：用隔离目录里的演示数据覆盖本地配置，仅开发构建提供。 */
export function installDevSampleData() {
  return invoke<number>("install_dev_sample_data");
}

export function completeProviderCredentials(input: ProviderInput) {
  return invoke<ProviderCredentialCompletionResult>("complete_provider_credentials", { input });
}

export function probeProviderSite(input: ProviderInput) {
  return invoke<ProviderSiteProbeResult>("probe_provider_site", { input });
}

export function detectProviderProtocol(input: ProviderInput) {
  return invoke<ProviderProtocolDetectionResult>("detect_provider_protocol", { input });
}

export function testProviderConnection(input: ProviderInput) {
  return invoke<ProviderConnectionTestResult>("test_provider_connection", { input });
}

export function probeCliTools(deep = false) {
  return invoke<CliEnvironmentProbeResult>("probe_cli_tools", { deep });
}

export function getCachedCliTools() {
  return invoke<CliEnvironmentProbeResult | null>("get_cached_cli_tools");
}

export function probeTerminals() {
  return invoke<TerminalEnvironmentProbeResult>("probe_terminals");
}

export function getAgentEnvironmentInventory(workspace?: string) {
  return invoke<AgentEnvironmentInventory>("get_agent_environment_inventory", {
    workspace: workspace || null,
  });
}

export interface AgentEnvironmentAccessInput {
  accessId: string;
  environmentId: string;
  workspace?: string;
}

export function readAgentEnvironmentAsset(assetId: string, access: AgentEnvironmentAccessInput) {
  return invoke<AgentAssetReadResult>("read_agent_environment_asset", {
    request: { targetId: assetId, ...access, workspace: access.workspace || null } satisfies AgentAssetReadRequest,
  });
}

export function openAgentEnvironmentAsset(
  assetId: string,
  access: AgentEnvironmentAccessInput,
  target: AgentAssetOpenTarget = "asset",
  acceptedRisks: AgentAssetAccessRisk[] = [],
) {
  return invoke<void>("open_agent_environment_asset", {
    request: { targetId: assetId, ...access, workspace: access.workspace || null, target, acceptedRisks } satisfies AgentAssetOpenRequest,
  });
}

export function readAgentEnvironmentSource(sourceId: string, access: AgentEnvironmentAccessInput) {
  return invoke<AgentAssetReadResult>("read_agent_environment_source", {
    request: { targetId: sourceId, ...access, workspace: access.workspace || null } satisfies AgentAssetReadRequest,
  });
}

export function openAgentEnvironmentSource(
  sourceId: string,
  access: AgentEnvironmentAccessInput,
  target: AgentAssetOpenTarget = "asset",
  acceptedRisks: AgentAssetAccessRisk[] = [],
) {
  return invoke<void>("open_agent_environment_source", {
    request: { targetId: sourceId, ...access, workspace: access.workspace || null, target, acceptedRisks } satisfies AgentAssetOpenRequest,
  });
}

export function planAgentAsset(request: AgentAssetPlanRequest, requestId: string, agentKind: AgentCliKind) {
  return invoke<AgentAssetPlan>("plan_agent_asset", { request, requestId, agentKind });
}

export function applyAgentAsset(request: AgentAssetApplyRequest) {
  return invoke<AgentAssetOperation>("apply_agent_asset", { request });
}

export function getAgentAssetOperation(operationId: string) {
  return invoke<AgentAssetOperation>("get_agent_asset_operation", { operationId });
}

export function cancelAgentAssetOperation(operationId: string) {
  return invoke<AgentAssetOperation>("cancel_agent_asset_operation", { operationId });
}

export function listAgentAssetOperations() {
  return invoke<AgentAssetOperation[]>("list_agent_asset_operations");
}

export function verifyAgentAssetOperation(operationId: string) {
  return invoke<AgentAssetOperation>("verify_agent_asset_operation", { operationId });
}

export function inspectAgentHook(agentKind: AgentCliKind) {
  return invoke<AgentHookInspection>("inspect_agent_hook", { agentKind });
}

export function planAgentHook(agentKind: AgentCliKind, mutation: AgentHookMutation) {
  return invoke<AgentHookPlan>("plan_agent_hook", { agentKind, mutation });
}

export function applyAgentHook(agentKind: AgentCliKind, plan: AgentHookPlan) {
  return invoke<AgentHookInspection>("apply_agent_hook", { agentKind, plan });
}

export function healthAgentHook(agentKind: AgentCliKind) {
  return invoke<AgentHookInspection>("health_agent_hook", { agentKind });
}

export function repairAgentHook(agentKind: AgentCliKind) {
  return invoke<AgentHookPlan>("repair_agent_hook", { agentKind });
}

export function verifyAgentHook(agentKind: AgentCliKind) {
  return invoke<AgentHookInspection>("verify_agent_hook", { agentKind });
}

export function previewLivenessPrompts(settings: AppSettings, count = 10) {
  return invoke<string[]>("preview_liveness_prompts", { settings, count });
}

export function launchTemporaryCli(input: TemporaryCliLaunchInput) {
  return invoke<TemporaryCliLaunchResult>("launch_temporary_cli", { input });
}

export function previewTemporaryCliLaunch(input: TemporaryCliLaunchInput) {
  return invoke<TemporaryCliLaunchPreview>("preview_temporary_cli_launch", { input });
}

export function getCliRuntimeSnapshot() {
  return invoke<CliRuntimeSnapshot>("get_cli_runtime_snapshot");
}

export function getAgentRuntimeSnapshot() {
  return invoke<AgentRuntimeSnapshot>("get_agent_runtime_snapshot");
}

export function activateAgentRuntime(runtimeId: string) {
  return invoke<void>("activate_agent_runtime", { runtimeId });
}

export function getTemporaryCliInstance(instanceId: string) {
  return invoke<TemporaryCliInstance | null>("get_temporary_cli_instance", { instanceId });
}

export function browseWorkspaceDirectories(path?: string) {
  return invoke<WorkspaceDirectoryListing>("browse_workspace_directories", { path });
}

export function forgetWorkspace(path: string) {
  return invoke<Workspace[]>("forget_workspace", { path });
}

export function previewCliConfig(
  id: string,
  cliKind: AgentCliKind,
  apiKeyLocalId: string,
  model?: string,
) {
  return invoke<AgentConfigurationEdit>("preview_cli_config", {
    id,
    cliKind,
    apiKeyLocalId,
    model: model?.trim() || null,
  });
}

export function syncAvailableModels(id: string) {
  return invoke<ProviderModelSyncResult>("sync_available_models", { id });
}

export function listProviderApiKeys(id: string) {
  return invoke<ProviderApiKeyOption[]>("list_provider_api_keys", { id });
}

export function listLocalProviderApiKeys(id: string) {
  return invoke<ProviderApiKeyOption[]>("list_local_provider_api_keys", { id });
}

export function addLocalProviderApiKey(id: string, key: string, remark: string) {
  return invoke<Provider>("add_local_provider_api_key", { id, key, remark });
}

export function setLocalProviderApiKeyRemark(id: string, localId: string, remark: string) {
  return invoke<Provider>("set_local_provider_api_key_remark", { id, localId, remark });
}

export function setDefaultLocalProviderApiKey(id: string, localId: string) {
  return invoke<Provider>("set_default_local_provider_api_key", { id, localId });
}

export function removeLocalProviderApiKey(id: string, localId: string) {
  return invoke<Provider>("remove_local_provider_api_key", { id, localId });
}

export function createProviderApiKey(id: string, credentialRevision: number, patch: ProviderApiKeyPatch) {
  return invoke<ProviderApiKeyOption[]>("create_provider_api_key", { id, credentialRevision, patch });
}

export function createProviderApiKeyForInput(input: ProviderInput, patch: ProviderApiKeyPatch) {
  return invoke<ProviderApiKeyOption>("create_provider_api_key_for_input", { input, patch });
}

export function getProviderApiKeyEditorContext(id: string, tokenId: string | null = null) {
  return invoke<ProviderApiKeyEditorContext>("get_provider_api_key_editor_context", { id, tokenId });
}

export function getProviderApiKeyEditorContextForInput(input: ProviderInput) {
  return invoke<ProviderApiKeyEditorContext>("get_provider_api_key_editor_context_for_input", { input });
}

export function updateProviderApiKey(id: string, credentialRevision: number, tokenId: string, patch: ProviderApiKeyPatch) {
  return invoke<ProviderApiKeyOption[]>("update_provider_api_key", { id, credentialRevision, tokenId, patch });
}

export function generateProviderAccessTokenForInput(input: ProviderInput) {
  return invoke<string>("generate_provider_access_token_for_input", { input });
}

export function deleteProviderApiKey(id: string, tokenId: string) {
  return invoke<ProviderApiKeyOption[]>("delete_provider_api_key", { id, tokenId });
}

export function getProviderUsage(id: string, period: string) {
  return invoke<ProviderUsageSummary>("get_provider_usage", { id, period });
}

export function getUsageOverview(period: string) {
  return invoke<ProviderUsageOverview>("get_usage_overview", { period });
}

export function getProviderRequestLogs(id: string, query: ProviderRequestLogsQuery) {
  return invoke<ProviderRequestLogsResult>("get_provider_request_logs", { id, query });
}

export function changeProviderPassword(id: string, originalPassword: string, password: string) {
  return invoke<string>("change_provider_password", { id, originalPassword, password });
}

export function changeProviderProfile(id: string, username: string, displayName: string) {
  return invoke<ProviderAccountMutationResult>("change_provider_profile", { id, username, displayName });
}

export function redeemProviderCode(id: string, code: string) {
  return invoke<ProviderAccountMutationResult>("redeem_provider_code", { id, code });
}

export function getProviderCheckInRecords(id: string, month: string) {
  return invoke<ProviderCheckInRecordsResult>("get_provider_check_in_records", { id, month });
}

export function probeProviderCapabilities(id: string) {
  return invoke<ProviderCapabilityProbeResult>("probe_provider_capabilities", { id });
}

export function getProviderInviteLink(id: string) {
  return invoke<string>("get_provider_invite_link", { id });
}

export function getSiteAnnouncements() {
  return invoke<SiteAnnouncementsSnapshot>("get_site_announcements");
}

export function markSiteAnnouncementRead(providerId: string, announcementId: string) {
  return invoke<void>("mark_site_announcement_read", { providerId, announcementId });
}

export function refreshProviders(ids: string[]) {
  return invoke<RefreshResult>("refresh_providers", { ids });
}

export function setProviderEnabled(id: string, enabled: boolean) {
  return invoke<Provider>("set_provider_enabled", { id, enabled });
}

export function setProviderAgentModel(id: string, cliKind: AgentCliKind, model: string | null) {
  return invoke<Provider>("set_provider_model_binding", { id, cliKind, model });
}
