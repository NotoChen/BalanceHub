import { invoke, isWebHost } from "./transport.ts";
import { openExternalLink } from "./app";
import { withTimeout } from "../utils/promise-timeout";
import type { Provider } from "../stores/provider-types";
import type {
  OAuthVendor,
  OAuthLoginTask,
  OAuthImportFile,
  OAuthImportPreview,
  OAuthImportRequest,
  OAuthAccountDetails,
  OAuthExportFormat,
  OAuthExportResult,
  OAuthExportTextResult,
} from "../stores/oauth-types";

function request<T>(
  name: string,
  args: Record<string, unknown> = {},
  timeout = 25_000,
) {
  return withTimeout(
    invoke<T>(name, args),
    timeout,
    "操作响应超时，请先核对任务或账号状态再重试",
  );
}
export const startOAuthLogin = (
  vendor: OAuthVendor,
  providerId: string | null,
) => request<OAuthLoginTask>("start_oauth_login", { vendor, providerId });
export const listOAuthLogins = () =>
  request<OAuthLoginTask[]>("list_oauth_logins");
export const cancelOAuthLogin = (id: string) =>
  request<void>("cancel_oauth_login", { id });
export const submitOAuthCallback = (id: string, value: string) =>
  request<void>("submit_oauth_callback", { id, value });
export const retryOAuthSave = (id: string) =>
  request<void>("retry_oauth_login_save", { id });
/** 桌面交给系统浏览器；浏览器版在新标签页打开同一份已校验地址。 */
export const openOAuthPage = async (id: string) => {
  if (!isWebHost) return request<void>("open_oauth_login_page", { id });
  const url = await request<string>("oauth_login_url", { id });
  return openExternalLink(url);
};
export const previewOAuthImport = (
  files: OAuthImportFile[],
  paths: string[],
  vendor: OAuthVendor | null,
) =>
  request<OAuthImportPreview>("preview_oauth_import", { files, paths, vendor });
export const discardOAuthImport = (token: string) =>
  request<void>("discard_oauth_import", { token });
export const applyOAuthImport = (input: OAuthImportRequest) =>
  request<Provider[]>("apply_oauth_import", { request: input });
export const getOAuthAccount = (id: string) =>
  request<OAuthAccountDetails>("get_oauth_account", { id });
export const getOAuthCredential = (id: string) =>
  request<string>("get_oauth_credential", { id });
export const replaceOAuthCredential = (
  id: string,
  content: string,
  revision: number,
) =>
  request<Provider>("replace_oauth_credential", { id, content, revision });
export const setOAuthRenewal = (id: string, enabled: boolean) =>
  request<Provider>("set_oauth_renewal", { id, enabled });
export const updateOAuthAccount = (
  id: string,
  name: string,
  remark: string,
  refreshInterval: number,
) =>
  request<Provider>("update_oauth_account", {
    id,
    name,
    remark,
    refreshInterval,
  });
export const exportOAuthAccount = (
  id: string,
  format: OAuthExportFormat,
  path: string,
  pauseRenewal: boolean,
) =>
  request<OAuthExportResult>("export_oauth_account", {
    id,
    format,
    path,
    pauseRenewal,
  });
/** 浏览器版导出：内容随响应返回，由前端下载；服务端不写入文件。 */
export const exportOAuthAccountText = (
  id: string,
  format: OAuthExportFormat,
  pauseRenewal: boolean,
) =>
  request<OAuthExportTextResult>(
    "export_oauth_account_text",
    { id, format, pauseRenewal },
    60_000,
  );
