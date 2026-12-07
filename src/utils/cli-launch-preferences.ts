const SKIP_CLI_LAUNCH_PREVIEW_KEY = "balancehub.skipCliLaunchPreview.v1";

export function loadSkipCliLaunchPreview(): boolean {
  if (typeof localStorage === "undefined") return false;
  try {
    return localStorage.getItem(SKIP_CLI_LAUNCH_PREVIEW_KEY) === "1";
  } catch {
    return false;
  }
}

export function saveSkipCliLaunchPreview(skip: boolean): void {
  if (typeof localStorage === "undefined") return;
  try {
    if (skip) localStorage.setItem(SKIP_CLI_LAUNCH_PREVIEW_KEY, "1");
    else localStorage.removeItem(SKIP_CLI_LAUNCH_PREVIEW_KEY);
  } catch {
    // 忽略受限存储环境下的持久化错误
  }
}
