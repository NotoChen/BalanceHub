import {
  NeedsHuman,
  bootstrapHtml,
  closeBrowserContext,
  isRemoteContext,
  keepOAuthInWindow,
  launchBrowser,
  WorkerError,
  WorkerCancelled,
} from "./launch.mjs";
import { IdentityProfile, profileCookieKey } from "./accounts.mjs";
import { pageNeedsIdentityLogin, pageNeedsVerification } from "./verification.mjs";

const AUTH_COOKIES = new Set(["session", "new_api_refresh"]);
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/// Identity-provider host families. A consent screen may only be approved when
/// the navigation into this platform started from the relay's own login page;
/// a page reached from anywhere else must not get its OAuth application
/// approved by the platform session kept in this profile.
function consentRealm(value) {
  let url;
  try { url = new URL(value); } catch { return null; }
  if (url.protocol !== "https:") return null;
  if (url.hostname === "github.com") return "github";
  if (url.hostname === "connect.linux.do" || url.hostname === "linux.do") return "linuxdo";
  return null;
}

/// The relay opens Linux DO / GitHub authorization in a popup. Only the exact
/// consent button on those two official hosts is clicked automatically; the
/// platform login form and any CAPTCHA stay under the user's control.
export function approveConsentButton() {
  const host = location.hostname;
  const github = host === "github.com";
  const linuxDo = host === "connect.linux.do" || host === "linux.do";
  if (!github && !linuxDo) return false;
  if (github && !location.pathname.startsWith("/login/oauth/authorize")) return false;
  if (linuxDo && !/^\/oauth2?\//.test(location.pathname)) return false;
  const visible = (element) => {
    const rect = element.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return false;
    const style = getComputedStyle(element);
    return style.visibility !== "hidden" && style.display !== "none";
  };
  // Linux DO Connect renders the consent action as an <a href="/oauth2/approve/…">
  // rather than a <button>; GitHub's page is a real button. Only follow an
  // anchor when it points at the matching official approval endpoint.
  const anchorApproves = (element) => {
    if (element.tagName !== "A") return true;
    const href = element.getAttribute("href");
    if (!href) return false;
    let url;
    try { url = new URL(href, location.href); } catch { return false; }
    if (github) {
      return url.hostname === "github.com" && url.pathname.startsWith("/login/oauth/authorize");
    }
    return (url.hostname === "connect.linux.do" || url.hostname === "linux.do")
      && /^\/oauth2?\/(?:approve)\//.test(url.pathname);
  };
  const control = [...document.querySelectorAll("button, [role=button], input[type=submit], a[href]")].find((element) => {
    if (element.disabled || element.getAttribute("aria-disabled") === "true") return false;
    const text = (element.textContent || element.value || "").trim();
    const approved = github ? /^(authorize|授权)/i.test(text) : /^(允许|授权|同意)/.test(text);
    return approved && anchorApproves(element) && visible(element);
  });
  if (!control) return false;
  control.click();
  return true;
}

function consentPage(value) {
  let url;
  try { url = new URL(value); } catch { return false; }
  if (url.protocol !== "https:") return false;
  if (url.hostname === "connect.linux.do" || url.hostname === "linux.do") return /^\/oauth2?\//.test(url.pathname);
  if (url.hostname === "github.com") return url.pathname.startsWith("/login/oauth/authorize");
  return false;
}

export function loginUser(value) {
  if (!value || !["string", "number"].includes(typeof value.id) || !String(value.id).trim()) return null;
  return { id: String(value.id), username: String(value.username || ""), displayName: String(value.display_name || "") };
}

function loginTitle({ title }) {
  if (window !== window.top) return;
  const apply = () => {
    if (document.title === title) return;
    window.__balancehubOriginalTitle = document.title;
    document.title = title;
  };
  document.addEventListener("DOMContentLoaded", () => {
    apply();
    new MutationObserver(apply).observe(document, { subtree: true, childList: true, characterData: true });
  }, { once: true });
}

// Login may navigate to an identity provider. Only the relay's responses and
// cookies can become business credentials; IdP storage stays in this profile.
export class LoginBrowser {
  constructor(emit = () => {}) {
    this.emit = emit;
    this.context = null;
    this.closing = false;
    this.closed = false;
    this.origin = null;
    this.base = "";
    this.basePath = "";
    this.auth = null;
    this.user = null;
    this.inFlightAuth = new Set();
    this.pendingResponses = new Set();
    this.handingOff = false;
    this.mechanism = "unknown";
    this.authPlatform = "unknown";
    this.responseSequence = 0;
    this.authSequence = 0;
    this.lastAuthActivity = 0;
    this.blockingNewAuth = false;
    this.freshUser = null;
    this.freshLoginSubmitted = false;
    this.requireFreshLogin = false;
    this.boundLoginStarted = false;
    this.lastPhase = null;
    this.headless = false;
    this.consentAttempts = new Set();
    this.pageRealm = new WeakMap();
    this.verificationWaitSince = null;
    this.identityWaitSince = null;
    this.remote = false;
    this.ownedPages = new Set();
    this.activePage = null;
  }

  trackedPages() {
    if (this.remote) return Array.from(this.ownedPages).filter((item) => !item.isClosed());
    return this.context?.pages().filter((item) => !item.isClosed()) ?? [];
  }

  async registerOwnedPage(page) {
    if (!page || this.ownedPages.has(page)) return page;
    this.ownedPages.add(page);
    this.activePage = page;
    page.on("popup", (popup) => { void this.registerOwnedPage(popup).catch(() => {}); });
    try { this.watchConsentNavigation(page); } catch { /* closed immediately */ }
    if (this.remote) {
      await page.addInitScript(loginTitle, { title: this.title }).catch(() => {});
      await page.addInitScript(keepOAuthInWindow).catch(() => {});
    }
    return page;
  }

  /// Follow each main-frame navigation so a consent page can be tied back to
  /// the relay login page that started it. A consent page opened by any other
  /// page (or reached after leaving the identity provider) stays manual.
  watchConsentNavigation(page) {
    const record = () => {
      let url;
      try { url = page.url(); } catch { return; }
      const previous = this.pageRealm.get(page);
      const realm = consentRealm(url);
      const trusted = realm && (
        (previous?.url && this.isTarget(previous.url))
        || previous?.realm === realm
      ) ? realm : null;
      this.pageRealm.set(page, { url, realm: trusted });
    };
    page.on("framenavigated", (frame) => {
      // A close racing a navigation must not surface as an unhandled event
      // listener error and take the whole worker down.
      try {
        if (frame === page.mainFrame()) record();
      } catch { /* page or context closed */ }
    });
    record();
  }

  progress(phase) {
    if (this.lastPhase === phase || this.closing || this.closed) return;
    this.lastPhase = phase;
    this.emit({ event: "progress", phase });
  }

  isTarget(url) {
    try { return new URL(url).origin === this.origin; } catch { return false; }
  }

  /// Relay endpoints live under the configured base path. Sharing a prefix
  /// length with that path is not enough: `/other/api/user/login` must never be
  /// treated as this relay's login just because the slice lines up.
  relativePath(url) {
    if (!this.isTarget(url)) return null;
    const path = new URL(url).pathname;
    if (this.basePath && path !== this.basePath && !path.startsWith(this.basePath + "/")) return null;
    return path.slice(this.basePath.length) || "/";
  }

  isAuth(url) {
    const path = this.relativePath(url);
    return path !== null
      && (path === "/api/user/login" || path.startsWith("/api/user/auth/") || path.startsWith("/api/oauth/"));
  }

  loginMechanism(url, method) {
    const path = this.relativePath(url);
    if (path === null) return "unknown";
    if (method === "POST" && path === "/api/user/login") return "password";
    // State, session refresh, binding and user/self are not a fresh login.
    const callback = /^\/api\/oauth\/([^/]+)\/?$/.exec(path);
    if (method === "GET" && callback && !["state", "bind", "unbind"].includes(callback[1])) return "oauth";
    return "unknown";
  }

  async targetCookies() {
    return this.context.cookies([`${this.base}/`, `${this.base}/api/user/auth/refresh`]);
  }

  async clearBusinessCookies() {
    for (const cookie of await this.targetCookies()) {
      if (AUTH_COOKIES.has(cookie.name)) {
        await this.context.clearCookies({ name: cookie.name, domain: cookie.domain, path: cookie.path });
      }
    }
  }

  async saveIdentityCookies() {
    if (!this.context || this.closed) return;
    // Chromium can discard session cookies at graceful exit. Retain them
    // explicitly too, with owner-only permissions, so reopening a small window
    // does not silently log out an OAuth platform that uses a session cookie.
    const target = await this.targetCookies();
    const business = new Set(target.filter((cookie) => AUTH_COOKIES.has(cookie.name)).map(profileCookieKey));
    await this.profile.save(this.context, business);
  }

  async observe(response, sequence) {
    const url = response.url();
    const authPath = this.relativePath(url);
    if (authPath === null) return;
    const auth = authPath === "/api/user/login"
      || authPath.startsWith("/api/user/auth/") || authPath.startsWith("/api/oauth/");
    if (!auth && authPath !== "/api/user/self") return;
    if (!response.ok() || !response.headers()["content-type"]?.includes("json")) return;
    const body = await response.body();
    if (body.length > 1024 * 1024) return;
    const payload = JSON.parse(body.toString("utf8"));
    if (payload.success !== true || !payload.data) return;
    const mechanism = this.loginMechanism(url, response.request().method());
    const data = payload.data;
    const user = loginUser(data.user || data);
    if (mechanism !== "unknown" && user) {
      this.freshUser = user;
      this.mechanism = mechanism;
    }
    if (mechanism === "oauth") {
      if (/\/github(?:\/|$)/i.test(authPath)) this.authPlatform = "github";
      if (/\/linux_?do(?:\/|$)/i.test(authPath)) this.authPlatform = "linuxDo";
    }
    if (user) this.user = user;
    if (auth && typeof data.access_token === "string" && data.access_token && data.session?.sid && user) {
      if (sequence < this.authSequence) return;
      this.authSequence = sequence;
      this.auth = {
        accessToken: data.access_token,
        accessExpiresAt: Number.isFinite(data.access_expires_at) ? data.access_expires_at : null,
        sessionId: String(data.session.sid),
      };
    }
  }

  async parkedPage(message) {
    const path = `${this.base}/__balancehub_login__?phase=${this.handingOff ? "handoff" : "opening"}`;
    const handler = (route) => route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: bootstrapHtml(this.title, message) });
    let page = this.trackedPages()[0];
    if (!page) {
      page = await this.context.newPage();
      if (this.remote) await this.registerOwnedPage(page);
    }
    await page.route(path, handler);
    try {
      await page.goto(path, { waitUntil: "domcontentloaded", timeout: 15_000 });
      if (!this.remote) {
        await page.evaluate(() => {
          for (const key of ["user", "token", "access_token", "refresh_token"]) localStorage.removeItem(key);
          sessionStorage.clear();
        });
      }
    } finally {
      await page.unroute(path, handler);
    }
    return page;
  }

  assertOpen() {
    if (this.closing || this.closed || !this.trackedPages().length) {
      throw new WorkerCancelled(this.requireFreshLogin ? "重新登录窗口已关闭，签到已取消" : "登录窗口已关闭，导入已取消");
    }
  }

  async startBoundLogin(page) {
    const onLoginPage = () => this.isTarget(page.url())
      && [this.basePath + "/login", this.basePath + "/sign-in"].includes(new URL(page.url()).pathname.replace(/\/+$/, ""));
    if (!this.requireFreshLogin || this.boundLoginStarted || this.freshLoginSubmitted || !onLoginPage()) return;
    const platform = { linuxDo: "Linux\\s*DO", github: "GitHub" }[this.profile.expectedPlatform];
    if (!platform) return;
    // Wait until the login page is usable, including after human verification.
    // Only select the bound platform; never click generic buttons or checkboxes.
    const name = new RegExp(`^(?:(?:使用|通过|用)\\s*)?${platform}(?:\\s*(?:账号|账户))?(?:\\s*(?:登录|登陆|继续))?$|^(?:log\\s*in|sign\\s*in|continue)\\s+with\\s+${platform}$`, "i");
    const button = page.getByRole("button", { name }).or(page.getByRole("link", { name }));
    try {
      if (await page.evaluate(pageNeedsVerification)) return;
      if (await button.count() === 1 && await button.isVisible() && await button.isEnabled()
        && onLoginPage() && !this.boundLoginStarted && !this.freshLoginSubmitted && !this.closing && !page.isClosed()) {
        // Once a click may have been delivered, do not submit it again even if
        // navigation takes time or the click's acknowledgement is interrupted.
        this.boundLoginStarted = true;
        await button.click({ timeout: 2_000, noWaitAfter: true });
      }
    } catch { /* Unknown or unavailable login controls stay open for the user. */ }
  }

  async approveConsent(page) {
    if (page.isClosed()) return false;
    let href;
    try { href = page.url(); } catch { return false; }
    const realm = consentRealm(href);
    if (!consentPage(href) || this.pageRealm.get(page)?.realm !== realm || this.consentAttempts.has(href)) return false;
    const clicked = await page.evaluate(approveConsentButton).catch(() => false);
    if (!clicked) return false;
    this.consentAttempts.add(href);
    if (this.requireFreshLogin) this.progress("loggingIn");
    return true;
  }

  async advanceBoundLogin() {
    if (!this.requireFreshLogin || this.freshLoginSubmitted) return;
    const pages = this.trackedPages();
    for (const page of pages.toReversed()) {
      const challenged = await page.evaluate(pageNeedsVerification).catch(() => null);
      if (challenged) {
        if (this.headless) {
          // A scheduled relogin cannot finish a CAPTCHA. Give the page a short
          // grace period for automatic clearance, then ask for a human instead
          // of holding the task for the full login timeout.
          this.verificationWaitSince ??= Date.now();
          if (Date.now() - this.verificationWaitSince > 20_000) throw new NeedsHuman("需要人工完成站点验证");
        } else {
          const wasWaiting = this.lastPhase === "waitingHuman";
          this.progress("waitingHuman");
          if (!wasWaiting) await page.bringToFront().catch(() => {});
        }
        this.identityWaitSince = null;
        return;
      }
      if (challenged === null) continue; // Navigation is still settling.
      this.verificationWaitSince = null;
      if (this.headless && await page.evaluate(pageNeedsIdentityLogin).catch(() => false)) {
        this.identityWaitSince ??= Date.now();
        if (Date.now() - this.identityWaitSince > 6_000) throw new NeedsHuman("需要使用绑定账号重新登录");
        return;
      }
      this.identityWaitSince = null;
      await this.startBoundLogin(page);
      if (this.freshLoginSubmitted) return;
    }
    this.verificationWaitSince = null;
    this.identityWaitSince = null;
    this.progress("waitingLogin");
  }

  async run({ url, providerName, accountName, profileDir, proxy, executablePath, cdpEndpoint, expectedPlatform, expectedIdentity,
    expectedUserId = "", requireFreshLogin = false, loginPath = "/login", headless = false, timeoutMs = 600_000 }) {
    const target = new URL(url);
    if (!["https:", "http:"].includes(target.protocol) || target.username || target.password || target.search || target.hash) {
      throw new WorkerError("中转站地址无效");
    }
    this.origin = target.origin;
    this.base = target.href.replace(/\/+$/, "");
    this.basePath = target.pathname.replace(/\/+$/, "");
    this.requireFreshLogin = requireFreshLogin === true;
    this.headless = headless === true;
    this.expectedUserId = String(expectedUserId).trim();
    if (this.requireFreshLogin && !this.expectedUserId) throw new WorkerError("缺少原站点账号，请先登录并导入再签到");
    this.title = `${providerName?.trim() || target.host}${accountName ? ` · ${accountName}` : ""} · ${this.requireFreshLogin ? "重新登录签到" : "登录并导入"} | BalanceHub`;
    this.profile = new IdentityProfile(profileDir, expectedPlatform, expectedIdentity);
    this.context = await launchBrowser({ profileDir, executablePath, cdpEndpoint, proxy, title: this.title,
      message: "正在打开站点登录页…", width: 520, height: 680, headless: this.headless }, this.emit);
    this.remote = isRemoteContext(this.context);
    this.context.on("close", () => { this.closed = true; });
    if (this.remote) {
      this.context.browser()?.on("disconnected", () => { this.closed = true; });
    } else {
      for (const page of this.context.pages()) {
        try { this.watchConsentNavigation(page); } catch { /* closed immediately */ }
      }
      this.context.on("page", (page) => {
        try { this.watchConsentNavigation(page); } catch { /* closed immediately */ }
      });
    }
    if (this.closing) {
      await closeBrowserContext(this.context, Array.from(this.ownedPages));
      this.context = null;
      throw new WorkerCancelled("登录已取消");
    }
    let page;
    if (this.remote) {
      // 远程调试模式复用用户日常浏览器的现有会话，不还原/覆盖其 Cookie，不干扰既有标签页；
      // 仅在强制重新登录签到时清理当前站点的业务会话 Cookie。
      if (this.requireFreshLogin) {
        await this.clearBusinessCookies();
      }
      page = await this.registerOwnedPage(await this.context.newPage());
    } else {
      await this.profile.restore(this.context);
      await this.clearBusinessCookies();
      await this.context.addInitScript(loginTitle, { title: this.title });
      await this.context.addInitScript(keepOAuthInWindow);
      // Crash-restored relay pages must never run a previous refresh chain.
      for (const existing of this.context.pages()) {
        if (existing.url().startsWith("data:")) continue;
        try {
          await existing.goto("about:blank");
        } catch (error) {
          // The user may close the window while restored pages are cleared;
          // that is a cancellation, not a login failure.
          this.assertOpen();
          if (!existing.isClosed()) throw error;
        }
      }
      page = await this.parkedPage(this.requireFreshLogin ? "正在打开站点，使用绑定账号重新登录后自动确认签到。" : "请在站点页面登录，完成后自动导入。");
    }
    this.profile.attach(this.context);
    this.context.on("request", (request) => {
      if (this.isAuth(request.url()) && !this.blockingNewAuth) { this.inFlightAuth.add(request); this.lastAuthActivity = Date.now(); }
      if (this.requireFreshLogin && !this.blockingNewAuth && this.loginMechanism(request.url(), request.method()) !== "unknown") {
        this.freshLoginSubmitted = true;
        this.progress("loggingIn");
      } else if (this.requireFreshLogin && this.isAuth(request.url())
        && new URL(request.url()).pathname === this.basePath + "/api/oauth/state") {
        // A user may choose the platform while the page is loading. Do not
        // start a second OAuth flow alongside that explicit choice.
        this.boundLoginStarted = true;
      }
    });
    const settled = (request) => {
      if (this.inFlightAuth.delete(request)) this.lastAuthActivity = Date.now();
    };
    this.context.on("requestfinished", settled);
    this.context.on("requestfailed", settled);
    this.context.on("response", (response) => {
      const pending = this.observe(response, ++this.responseSequence).catch(() => {});
      this.pendingResponses.add(pending);
      void pending.finally(() => this.pendingResponses.delete(pending));
    });
    const login = ["/login", "/sign-in"].includes(loginPath) ? loginPath : "/login";
    await page.goto(this.base + login, { waitUntil: "domcontentloaded", timeout: 30_000 }).catch((error) => {
      this.assertOpen();
      this.profile.assertIdentity();
      if (!String(error).includes("Timeout")) throw error;
    });
    this.assertOpen();
    await page.bringToFront();
    if (!this.requireFreshLogin) this.progress("waitingHuman");
    const deadline = Date.now() + Math.max(1_000, Math.min(timeoutMs, 600_000));
    let nextSnapshot = Date.now() + 5_000;
    while (Date.now() < deadline) {
      this.assertOpen();
      this.profile.assertIdentity();
      for (const targetPage of this.trackedPages()) {
        if (await this.approveConsent(targetPage)) break;
      }
      await this.advanceBoundLogin();
      const cookies = await this.targetCookies();
      if (!this.requireFreshLogin && !this.user && cookies.some((cookie) => cookie.name === "session")) {
        for (const targetPage of this.trackedPages().filter((item) => this.isTarget(item.url()))) {
          const user = await targetPage.evaluate(() => {
            try { return JSON.parse(localStorage.getItem("user")); } catch { return null; }
          }).catch(() => null);
          this.user = loginUser(user) || this.user;
        }
      }
      if (this.user && (!this.requireFreshLogin || this.freshUser) && (this.auth && cookies.some((cookie) => cookie.name === "new_api_refresh")
        || !this.auth && cookies.some((cookie) => cookie.name === "session"))) {
        return await this.handoff();
      }
      if (!this.remote && Date.now() >= nextSnapshot) {
        await this.saveIdentityCookies();
        nextSnapshot = Date.now() + 5_000;
      }
      await pause(400);
    }
    throw new WorkerError(
      this.requireFreshLogin ? "重新登录等待超时" : "登录等待超时，请重新点击登录并导入",
      "loginTimeout",
    );
  }

  async handoff() {
    if (this.requireFreshLogin && !this.freshUser) throw new WorkerError("未观察到本次重新登录，不能将旧会话记为签到");
    if (this.requireFreshLogin) this.progress("verifyingResult");
    this.handingOff = true;
    // Stop new SPA refreshes, then drain the already submitted requests before
    // parking pages. Otherwise a server-side rotation could outlive our snapshot.
    await this.context.route((url) => this.isAuth(url.href), (route) => route.abort());
    this.blockingNewAuth = true;
    this.lastAuthActivity = Date.now();
    const deadline = Date.now() + 15_000;
    while (this.inFlightAuth.size || this.pendingResponses.size || Date.now() - this.lastAuthActivity < 400) {
      this.assertOpen();
      if (Date.now() > deadline) throw new WorkerError("登录响应尚未完成，请重新登录导入");
      await pause(100);
    }
    for (const page of this.trackedPages()) {
      if (this.isTarget(page.url())) await page.goto("about:blank");
    }
    const page = await this.parkedPage(this.requireFreshLogin ? "重新登录已完成，正在核对原账号并确认签到…" : "登录成功，正在核对账号并导入…");
    const auth = this.auth;
    const user = this.user;
    const result = await page.evaluate(async ({ base, token, userId }) => {
      const headers = token ? { authorization: `Bearer ${token}` } : { "new-api-user": userId };
      const response = await fetch(base + "/api/user/self", {
        headers, credentials: "include", redirect: "error", cache: "no-store", signal: AbortSignal.timeout(20_000),
      });
      return response.ok ? response.json() : null;
    }, { base: this.base, token: auth?.accessToken || "", userId: user.id });
    const verified = result?.success === true ? loginUser(result.data) : null;
    if (!verified || verified.id !== user.id) throw new WorkerError("未能确认目标站点账号，请重新登录导入");
    if (this.requireFreshLogin && (verified.id !== this.freshUser.id || verified.id !== this.expectedUserId)) {
      throw new WorkerError("重新登录的账号与原站点账号不一致，本次结果不会写入卡片");
    }
    const cookies = await this.targetCookies();
    const refreshCookie = cookies.find((cookie) => cookie.name === "new_api_refresh")?.value || "";
    if (auth && !refreshCookie) throw new WorkerError("站点没有返回可续期的登录会话，请重新登录");
    const platform = this.mechanism === "password" ? "unknown"
      : this.authPlatform !== "unknown" ? this.authPlatform : this.profile.entryPlatform;
    this.profile.assertLoginPlatform(platform);
    this.profile.selectPlatform(platform);
    if (!this.remote) {
      await this.saveIdentityCookies();
    }
    this.profile.assertIdentity();
    if (["linuxDo", "github"].includes(this.profile.expectedPlatform) && this.mechanism === "password" && this.profile.platform === "unknown") {
      throw new WorkerError("本次使用的是站点密码登录，请选择站点账号类型或使用所选平台登录");
    }
    return {
      cookieHeader: cookies.filter((cookie) => cookie.name !== "new_api_refresh")
        .map((cookie) => `${cookie.name}=${cookie.value}`).join("; "),
      accessToken: auth?.accessToken || "", accessExpiresAt: auth?.accessExpiresAt ?? null,
      refreshCookie, sessionId: auth?.sessionId || "", user: verified,
      mechanism: platform !== "unknown" ? "oauth" : this.mechanism,
      platform: this.profile.platform, platformIdentity: this.profile.identity,
      freshLogin: this.freshUser?.id === verified.id,
    };
  }

  async close() {
    if (this.closing) return;
    this.closing = true;
    if (this.context && !this.closed) {
      if (!this.remote) {
        await this.saveIdentityCookies().catch(() => {});
        await this.clearBusinessCookies().catch(() => {});
      }
      await closeBrowserContext(this.context, Array.from(this.ownedPages));
    }
    this.ownedPages.clear();
    this.activePage = null;
    this.context = null;
  }
}
