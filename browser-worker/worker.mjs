import {
  bootstrapHtml,
  closeBrowserContext,
  describeBrowserError,
  isRemoteContext,
  launchBrowser,
  NeedsHuman,
  showBrowserWindow,
  WorkerCancelled,
  WorkerError,
} from "./launch.mjs";
import { LoginBrowser } from "./login.mjs";
import { AccountBrowser } from "./accounts.mjs";
import { pageNeedsVerification, renderTurnstile, verificationFailure } from "./verification.mjs";
import { createInterface } from "node:readline";
import { realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";

const MAX_BODY_BYTES = 1024 * 1024;
const REQUEST_TIMEOUT_MS = 30_000;
const VERIFY_TIMEOUT_MS = 180_000;
const SHIELD_COOKIE = /^(cf_clearance|__cf_bm|cf_chl_.*|acw_tc|acw_sc__v2)$/;

function keepVerificationTitle({ origin, title }) {
  if (window !== window.top || location.origin !== origin) return;
  const apply = () => {
    if (document.title === title) return;
    // Preserve the real page title for challenge detection before displaying
    // the account's station label in Chromium's window caption.
    window.__balancehubOriginalTitle = document.title;
    document.title = title;
  };
  const start = () => {
    apply();
    new MutationObserver(apply).observe(document, {
      subtree: true, childList: true, characterData: true,
    });
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start, { once: true });
  else start();
}

export function sameOriginUrl(origin, target) {
  const url = new URL(target, origin);
  if (url.origin !== new URL(origin).origin || url.username || url.password) {
    throw new WorkerError("页面已离开目标站点，已停止发送账号凭据");
  }
  return url.href;
}

/// Playwright reports these once the page or its renderer can no longer run an
/// evaluation. Retrying the same page only burns the remaining timeout, so the
/// task stops with the actual reason instead of a generic "verification timed
/// out" three minutes later.
function pageGone(error) {
  return /Target (?:page, context or browser has been closed|crashed)|Page crashed|browser has been closed/i
    .test(String(error));
}

export class BrowserWorker {
  constructor(emit = () => {}) {
    this.emit = emit;
    this.context = null;
    this.page = null;
    this.origin = null;
    this.browserPid = null;
    this.closing = false;
    this.windowSession = null;
    this.windowId = null;
    this.lastPanelSize = null;
    this.autoShield = true;
    this.ownedPages = [];
  }

  async login(params) {
    if (this.context || this.loginBrowser || this.closing) throw new WorkerError("浏览器任务已启动或已取消");
    this.loginBrowser = new LoginBrowser(this.emit);
    return this.loginBrowser.run(params);
  }

  async account(params) {
    if (this.context || this.loginBrowser || this.accountBrowser || this.closing) throw new WorkerError("浏览器任务已启动或已取消");
    this.accountBrowser = new AccountBrowser(this.emit);
    return this.accountBrowser.run(params);
  }

  async showWindow() {
    if (this.closing) throw new WorkerError("登录窗口已关闭");
    return showBrowserWindow(
      this.accountBrowser?.context || this.loginBrowser?.context || this.context,
      this.accountBrowser?.activePage || this.loginBrowser?.activePage || this.page,
    );
  }

  async probe({ profileDir, executablePath, cdpEndpoint }) {
    if (this.context || this.closing) throw new WorkerError("浏览器检查已启动或已取消");
    this.context = await launchBrowser({ profileDir, executablePath, cdpEndpoint, proxy: { direct: true }, headless: true }, this.emit);
    if (this.closing) {
      await closeBrowserContext(this.context, this.ownedPages);
      this.context = null;
      throw new WorkerError("浏览器检查已取消");
    }
    if (!isRemoteContext(this.context)) {
      const page = this.context.pages()[0] || await this.context.newPage();
      await page.goto("about:blank", { timeout: 10_000 });
    }
    return { version: this.context.browser().version() };
  }

  async open({ url, providerName, profileDir, proxy, cookies = [], executablePath, cdpEndpoint, interactive = false, autoShield = true, headless = false }) {
    if (this.context || this.closing) throw new WorkerError("浏览器任务已启动或已取消");
    const target = new URL(url);
    if (!["https:", "http:"].includes(target.protocol) || target.username || target.password) {
      throw new WorkerError("站点地址无效");
    }
    this.origin = target.origin;
    this.providerName = typeof providerName === "string" && providerName.trim() ? providerName.trim() : target.host;
    this.siteHost = target.host;
    this.windowTitle = `${this.providerName} · 签到验证 | BalanceHub`;
    const bootstrap = bootstrapHtml(this.windowTitle);
    this.interactive = interactive;
    this.autoShield = autoShield;
    this.context = await launchBrowser({ profileDir, executablePath, cdpEndpoint, proxy, title: this.windowTitle, headless }, this.emit);
    const remote = isRemoteContext(this.context);
    if (this.closing) {
      await closeBrowserContext(this.context, this.ownedPages);
      this.context = null;
      throw new WorkerCancelled("签到验证已取消");
    }
    // 远程调试模式绝不全局清 cookie（避免登出用户的其他网站），只按当前站点域名作用域处理。
    if (remote) {
      if (cookies.length) {
        await this.context.clearCookies({ domain: target.hostname, name: "session" });
      }
      if (!this.autoShield) {
        await this.context.clearCookies({ domain: target.hostname, name: SHIELD_COOKIE });
        cookies = cookies.filter(({ name }) => !SHIELD_COOKIE.test(name));
      }
    } else {
      // The configured account is authoritative; never inherit a previous login.
      await this.context.clearCookies({ name: "session" });
      if (!this.autoShield) {
        await this.context.clearCookies({ name: SHIELD_COOKIE });
        cookies = cookies.filter(({ name }) => !SHIELD_COOKIE.test(name));
      }
    }
    if (cookies.length) {
      await this.context.addCookies(cookies.map(({ name, value }) => ({
        name, value, url: this.origin, httpOnly: true, secure: target.protocol === "https:",
      })));
    }
    if (remote) {
      this.page = await this.context.newPage();
      this.ownedPages.push(this.page);
    } else {
      this.page = this.context.pages()[0] || await this.context.newPage();
    }
    this.page.setDefaultTimeout(REQUEST_TIMEOUT_MS);
    await this.page.addInitScript(keepVerificationTitle, { origin: this.origin, title: this.windowTitle });
    if (!remote) {
      try {
        this.windowSession = await this.context.newCDPSession(this.page);
        this.windowId = (await this.windowSession.send("Browser.getWindowForTarget")).windowId;
      } catch {
        // Some window managers do not expose window bounds; the small window is
        // still scrollable and can be resized manually.
        await this.windowSession?.detach().catch(() => {});
        this.windowSession = null;
      }
    }
    if (this.autoShield) {
      await this.navigate({ path: target.href });
    } else {
      // Keep a same-origin document for Turnstile without loading a page shield.
      const bootstrapRoute = (route) => route.fulfill({
        status: 200,
        contentType: "text/html; charset=utf-8",
        body: bootstrap,
      });
      await this.page.route(target.href, bootstrapRoute);
      try {
        await this.page.goto(target.href, { waitUntil: "domcontentloaded", timeout: REQUEST_TIMEOUT_MS });
      } finally {
        await this.page.unroute(target.href, bootstrapRoute);
      }
      this.assertOrigin();
    }
    return {};
  }

  assertOrigin() {
    if (!this.page || this.page.isClosed() || this.closing) {
      throw new WorkerCancelled("验证窗口已关闭，签到已取消");
    }
    sameOriginUrl(this.origin, this.page.url());
  }

  async navigate({ path }) {
    if (!this.autoShield) throw new WorkerError("已关闭自动处理站点防护，未打开页面验证");
    const url = sameOriginUrl(this.origin, path);
    try {
      await this.page.goto(url, { waitUntil: "domcontentloaded", timeout: REQUEST_TIMEOUT_MS });
    } catch (error) {
      if (this.page.isClosed() || this.closing) throw new WorkerCancelled("验证窗口已关闭，签到已取消");
      if (!String(error).includes("Timeout")) throw error;
    }
    this.assertOrigin();
    await this.waitForClearance();
    return {};
  }

  async waitForClearance() {
    const started = Date.now();
    let announced = false;
    while (Date.now() - started < VERIFY_TIMEOUT_MS) {
      this.assertOrigin();
      let challenged;
      try {
        challenged = await this.page.evaluate(pageNeedsVerification);
      } catch (error) {
        if (this.page.isClosed() || this.closing) throw new WorkerCancelled("验证窗口已关闭，签到已取消");
        if (pageGone(error)) throw new WorkerError("验证页面已崩溃，请稍后重新签到");
        // Navigation destroys the execution context briefly; poll again.
        await this.pause(500);
        continue;
      }
      if (!challenged) return;
      if (!this.autoShield) throw new WorkerError("已关闭自动处理站点防护，验证已停止");
      if (!announced) {
        this.emit({ event: "progress", phase: this.interactive ? "waitingHuman" : "verifying" });
        if (this.interactive) await this.page.bringToFront();
        announced = true;
      }
      if (!this.interactive && Date.now() - started > 12_000) throw new NeedsHuman("需要人工完成站点验证");
      await this.pause(500);
    }
    throw new WorkerError("浏览器验证超时，请稍后重新签到");
  }

  async verify({ siteKey }) {
    this.assertOrigin();
    if (typeof siteKey !== "string" || !/^[A-Za-z0-9_-]{6,200}$/.test(siteKey)) {
      throw new WorkerError("站点未提供有效的 Turnstile 验证配置");
    }
    this.emit({ event: "progress", phase: "verifying" });
    // The page is a same-origin API document, with no site's check-in callback.
    // Rust remains the sole owner of the subsequent POST.
    try {
      await this.page.evaluate(renderTurnstile, { siteKey, providerName: this.providerName, siteHost: this.siteHost, windowTitle: this.windowTitle });
    } catch (error) {
      if (this.page.isClosed() || this.closing) throw new WorkerCancelled("验证窗口已关闭，签到已取消");
      throw new WorkerError(String(error).includes("verification_script_timeout")
        ? "验证码组件加载超时，请检查网络或代理后重试"
        : "验证码组件加载失败，请检查网络或站点配置后重试");
    }
    this.lastPanelSize = null;
    const started = Date.now();
    let announced = false;
    while (Date.now() - started < VERIFY_TIMEOUT_MS) {
      this.assertOrigin();
      await this.fitVerificationWindow();
      let state;
      try {
        state = await this.page.evaluate(() => window.__balancehubVerification);
      } catch (error) {
        if (this.page.isClosed() || this.closing) throw new WorkerCancelled("验证窗口已关闭，签到已取消");
        if (pageGone(error)) throw new WorkerError("验证页面已崩溃，请稍后重新签到");
        throw error;
      }
      const failure = verificationFailure(state);
      if (failure) throw new WorkerError(failure);
      const token = state.token;
      if (typeof token === "string" && token.length > 0) {
        await this.page.evaluate(() => { window.__balancehubVerification.token = ""; });
        return { token };
      }
      if (state.interactive && !announced) {
        if (!this.interactive) throw new NeedsHuman("需要人工完成 Turnstile 验证");
        this.emit({ event: "progress", phase: "waitingHuman" });
        await this.page.bringToFront();
        announced = true;
      }
      await this.pause(500);
    }
    throw new WorkerError("Turnstile 验证超时，请稍后重新签到");
  }

  async fitVerificationWindow() {
    if (!this.windowSession) return;
    try {
      const layout = await this.page.evaluate(() => {
        const panel = document.getElementById("balancehub-verification");
        if (!panel) return null;
        const rect = panel.getBoundingClientRect();
        return {
          width: Math.ceil(Math.max(rect.width, panel.scrollWidth)),
          height: Math.ceil(Math.max(rect.height, panel.scrollHeight)),
          frameWidth: Math.max(0, outerWidth - innerWidth),
          frameHeight: Math.max(0, outerHeight - innerHeight),
          availableWidth: screen.availWidth,
          availableHeight: screen.availHeight,
          availableLeft: screen.availLeft,
          availableTop: screen.availTop,
        };
      });
      if (!layout) return;
      const panelSize = `${layout.width}x${layout.height}`;
      // Do not fight a user's manual resize on each verification poll.
      if (panelSize === this.lastPanelSize) return;
      const { bounds } = await this.windowSession.send("Browser.getWindowBounds", { windowId: this.windowId });
      if (bounds.windowState !== "normal") return;
      const width = Math.min(layout.availableWidth, Math.max(360, layout.width + layout.frameWidth));
      const height = Math.min(layout.availableHeight, Math.max(190, layout.height + layout.frameHeight));
      await this.windowSession.send("Browser.setWindowBounds", {
        windowId: this.windowId,
        bounds: {
          width,
          height,
          left: Math.max(layout.availableLeft, Math.min(bounds.left, layout.availableLeft + layout.availableWidth - width)),
          top: Math.max(layout.availableTop, Math.min(bounds.top, layout.availableTop + layout.availableHeight - height)),
        },
      });
      this.lastPanelSize = panelSize;
    } catch {
      // Layout support must not interrupt verification or leave a retry timer.
      await this.windowSession?.detach().catch(() => {});
      this.windowSession = null;
    }
  }

  async fetch({ path, method = "GET", headers = {}, body }) {
    this.assertOrigin();
    if (!this.autoShield) await this.context.clearCookies({ name: SHIELD_COOKIE });
    const url = sameOriginUrl(this.origin, path);
    if (!["GET", "POST"].includes(method)) throw new WorkerError("不支持的签到请求方法");
    return this.page.evaluate(async (input) => {
      if (location.origin !== input.origin) throw new Error("origin_changed");
      const response = await fetch(input.url, {
        method: input.method,
        headers: input.headers,
        body: input.method === "GET" ? undefined : input.body ?? "",
        credentials: "include",
        redirect: "error",
        cache: "no-store",
        signal: AbortSignal.timeout(input.timeout),
      });
      const reader = response.body?.getReader();
      const decoder = new TextDecoder();
      let text = "";
      let bytes = 0;
      if (reader) {
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          bytes += value.byteLength;
          if (bytes > input.limit) {
            await reader.cancel();
            throw new Error("response_too_large");
          }
          text += decoder.decode(value, { stream: true });
        }
      }
      text += decoder.decode();
      return {
        status: response.status,
        headers: Object.fromEntries(
          ["content-type", "cf-mitigated", "retry-after"]
            .map((name) => [name, response.headers.get(name)])
            .filter(([, value]) => value !== null),
        ),
        body: text,
        url: response.url,
      };
    }, { origin: this.origin, url, method, headers, body, limit: MAX_BODY_BYTES, timeout: REQUEST_TIMEOUT_MS });
  }

  async pause(ms) {
    await new Promise((resolve) => setTimeout(resolve, ms));
  }

  async cookies({ url } = {}) {
    this.assertOrigin();
    return { cookies: await this.context.cookies(url ? [this.origin, sameOriginUrl(this.origin, url)] : this.origin) };
  }

  async clearSession() {
    this.assertOrigin();
    if (isRemoteContext(this.context)) {
      await this.context.clearCookies({ domain: new URL(this.origin).hostname, name: "session" });
    } else {
      await this.context.clearCookies({ name: "session" });
    }
    return {};
  }

  async close() {
    this.closing = true;
    await this.loginBrowser?.close();
    await this.accountBrowser?.close();
    if (this.context) {
      await closeBrowserContext(this.context, this.ownedPages);
      this.context = null;
    }
    this.ownedPages = [];
    this.windowSession = null;
    return {};
  }
}

export function createWorkerRequestDispatcher(worker, emit) {
  let queue = Promise.resolve();
  const reply = async (message) => {
    const reference = message?.controlId === undefined ? { id: message?.id } : { controlId: message.controlId };
    try {
      const data = await worker[message.op](message.params || {});
      emit({ ...reference, ok: true, data });
    } catch (error) { fail(reference, error); }
  };
  function fail(reference, error) {
    // Control-flow classes first; ordinary failures carry their own stable
    // code so callers never have to inspect the localized message.
    const code = error instanceof NeedsHuman
      ? "needsHuman"
      : error instanceof WorkerCancelled
        ? "cancelled"
        : error instanceof WorkerError
          ? error.code
          : "failed";
    emit({ ...reference, ok: false, code, error: describeBrowserError(error) });
  }
  return (line) => {
    let message;
    try {
      if (Buffer.byteLength(line) > 128 * 1024) throw new WorkerError("浏览器请求过长");
      message = JSON.parse(line);
      if (message.op === "showWindow" && Number.isSafeInteger(message.controlId) && message.controlId > 0) {
        return reply(message);
      }
      if (message.controlId !== undefined || !["login", "account", "probe", "open", "navigate", "verify", "fetch", "cookies", "clearSession", "close"].includes(message.op)) {
        throw new WorkerError("不支持的浏览器操作");
      }
      // Business requests remain serial; window controls bypass a long login.
      queue = queue.then(() => reply(message));
      return queue;
    } catch (error) {
      fail(message?.controlId === undefined ? { id: message?.id } : { controlId: message.controlId }, error);
      return Promise.resolve();
    }
  };
}

async function main() {
  const emit = (message) => process.stdout.write(JSON.stringify(message) + "\n");
  const worker = new BrowserWorker(emit);
  let stopping = false;
  const stop = async () => {
    if (stopping) return;
    stopping = true;
    const deadline = setTimeout(() => process.exit(1), 5_000);
    deadline.unref();
    await worker.close();
    process.exit(0);
  };
  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
  const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
  input.once("close", stop);
  const dispatch = createWorkerRequestDispatcher(worker, emit);
  input.on("line", (line) => { if (!stopping) void dispatch(line); });
  await new Promise((resolve) => input.once("close", resolve));
}

// The launcher may pass a symlinked path (`/tmp`, macOS `/var`): compare resolved
// paths so the worker does not exit before reading its first request.
function isEntryPoint() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

if (isEntryPoint()) {
  await main();
}
