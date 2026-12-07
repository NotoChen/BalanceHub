import assert from "node:assert/strict";
import test from "node:test";
import type { BrowserRuntimeStatus, BrowserSelection } from "../src/api/browser-runtime.ts";
import { createBrowserRuntimeController, type BrowserRuntimeSnapshot } from "../src/utils/browser-runtime-controller.ts";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
function status(revision: number, detectedAt = 0): BrowserRuntimeStatus {
  return { phase: "notInstalled", message: "待安装", ready: false, installed: false, browser: null, systemBrowsers: [], selection: { mode: "managed" }, runtimeReady: false,
    expectedVersion: "fixture", installedVersion: null, progress: null, revision, detectedAt, canInstall: true,
    canUninstall: false, runtimeDownloadBytes: 1, browserDownloadBytes: 1 };
}
function api() {
  return { status: async (_force: boolean) => status(1), listen: async (_receive: (status: BrowserRuntimeStatus) => void) => () => {},
    install: async (_selection: BrowserSelection, _repair: boolean) => status(2), selectBrowser: async (_selection: BrowserSelection) => status(2), cancel: async () => {}, uninstall: async () => status(3) };
}

test("a failed event subscription still reads the current status", async () => {
  let snapshot!: BrowserRuntimeSnapshot;
  let reads = 0;
  const controller = createBrowserRuntimeController({
    ...api(),
    listen: async () => { throw new Error("事件监听不可用"); },
    status: async () => { reads += 1; return status(1); },
  }, (next) => { snapshot = next; });
  await controller.start();
  assert.equal(reads, 1, "监听失败不能跳过首次状态读取");
  assert.equal(snapshot.status?.phase, "notInstalled");
  assert.equal(snapshot.pending, "");
  controller.stop();
});

test("the component panel closes immediately while installation IPC is pending", async () => {
  const install = deferred<BrowserRuntimeStatus>();
  let snapshot!: BrowserRuntimeSnapshot;
  const controller = createBrowserRuntimeController({ ...api(), install: () => install.promise }, (next) => { snapshot = next; });
  await controller.start();
  controller.setVisible(true);
  const pending = controller.install({ mode: "managed" });
  assert.equal(snapshot.pending, "install");
  controller.setVisible(false);
  assert.equal(snapshot.visible, false);
  assert.equal(snapshot.pending, "install");
  install.reject(new Error("安装请求超时"));
  await pending;
  assert.equal(snapshot.pending, "");
  assert.match(snapshot.error, /超时/);
  controller.stop();
});

test("late install acknowledgements cannot replace newer backend progress", async () => {
  const install = deferred<BrowserRuntimeStatus>();
  let receive!: (status: BrowserRuntimeStatus) => void;
  let snapshot!: BrowserRuntimeSnapshot;
  const controller = createBrowserRuntimeController({ ...api(), install: () => install.promise,
    listen: async (callback) => { receive = callback; return () => {}; },
  }, (next) => { snapshot = next; });
  await controller.start();
  const pending = controller.install({ mode: "managed" });
  receive({ ...status(9), phase: "ready", ready: true });
  install.resolve({ ...status(2), phase: "installing" });
  await pending;
  assert.equal(snapshot.status?.phase, "ready");
  assert.equal(snapshot.pending, "");
  controller.stop();
});

test("a backend restart cannot be masked by the previous process's revision high-water mark", async () => {
  let receive!: (status: BrowserRuntimeStatus) => void;
  let snapshot!: BrowserRuntimeSnapshot;
  const controller = createBrowserRuntimeController({ ...api(),
    listen: async (callback) => { receive = callback; return () => {}; },
  }, (next) => { snapshot = next; });
  await controller.start();
  receive(status(20, 1_000));
  assert.equal(snapshot.status?.revision, 20);
  // 服务端重启后 revision 从 1 重新计数，但 detectedAt 是后端的墙钟时间，仍然前进。
  receive(status(1, 2_000));
  assert.equal(snapshot.status?.revision, 1, "重启后的新状态不能被旧 revision 挡住");
  receive(status(2, 2_000));
  assert.equal(snapshot.status?.revision, 2);
  // 同一进程内仍然按 revision 拒绝过期状态，包括重启后较早的一条。
  receive(status(1, 2_000));
  assert.equal(snapshot.status?.revision, 2);
  controller.stop();
});

test("a disposed component controller releases a late event subscription", async () => {
  const listener = deferred<() => void>();
  let disposed = false;
  const controller = createBrowserRuntimeController({ ...api(), listen: () => listener.promise }, () => {});
  const starting = controller.start();
  controller.stop();
  listener.resolve(() => { disposed = true; });
  await starting;
  assert.equal(disposed, true);
});

test("selecting an installed browser is independent of downloading and keeps the panel closable", async () => {
  const selection = deferred<BrowserRuntimeStatus>();
  let snapshot!: BrowserRuntimeSnapshot;
  let requested: BrowserSelection | undefined;
  const controller = createBrowserRuntimeController({ ...api(),
    install: async () => { throw new Error("switching a browser must not download components"); },
    selectBrowser: (browser) => { requested = browser; return selection.promise; },
  }, (next) => { snapshot = next; });
  await controller.start();
  controller.setVisible(true);
  const pending = controller.selectBrowser({ mode: "system", path: "/fixture/Chrome" });
  controller.setVisible(false);
  assert.equal(snapshot.visible, false);
  assert.deepEqual(requested, { mode: "system", path: "/fixture/Chrome" });
  selection.reject(new Error("浏览器启动超时"));
  await pending;
  assert.equal(snapshot.pending, "");
  assert.match(snapshot.error, /超时/);
  controller.stop();
});

test("a late selection acknowledgement cannot replace completed or cancelled validation", async () => {
  const selection = deferred<BrowserRuntimeStatus>();
  let snapshot!: BrowserRuntimeSnapshot;
  let receive!: (status: BrowserRuntimeStatus) => void;
  const controller = createBrowserRuntimeController({ ...api(), selectBrowser: () => selection.promise,
    listen: async (callback) => { receive = callback; return () => {}; },
  }, (next) => { snapshot = next; });
  await controller.start();
  const pending = controller.selectBrowser({ mode: "managed" });
  receive({ ...status(8), phase: "cancelled" });
  selection.resolve({ ...status(2), phase: "checking" });
  await pending;
  assert.equal(snapshot.status?.phase, "cancelled");
  assert.equal(snapshot.pending, "");
  controller.stop();
});

test("disposing during selection prevents late results from writing to the UI", async () => {
  const selection = deferred<BrowserRuntimeStatus>();
  let updates = 0;
  const controller = createBrowserRuntimeController({ ...api(), selectBrowser: () => selection.promise }, () => { updates++; });
  await controller.start();
  const pending = controller.selectBrowser({ mode: "managed" });
  controller.stop();
  const before = updates;
  selection.resolve({ ...status(9), phase: "ready", ready: true });
  await pending;
  assert.equal(updates, before);
});

test("selecting a remote CDP browser keeps panel closable and releases state on connection failure", async () => {
  const selection = deferred<BrowserRuntimeStatus>();
  let snapshot!: BrowserRuntimeSnapshot;
  let requested: BrowserSelection | undefined;
  const controller = createBrowserRuntimeController({ ...api(),
    selectBrowser: (browser) => { requested = browser; return selection.promise; },
  }, (next) => { snapshot = next; });
  await controller.start();
  controller.setVisible(true);
  const pending = controller.selectBrowser({ mode: "remote", endpoint: "http://127.0.0.1:9222" });
  controller.setVisible(false);
  assert.equal(snapshot.visible, false);
  assert.deepEqual(requested, { mode: "remote", endpoint: "http://127.0.0.1:9222" });
  selection.reject(new Error("无法连接到远程调试浏览器"));
  await pending;
  assert.equal(snapshot.pending, "");
  assert.match(snapshot.error, /远程调试浏览器/);
  controller.stop();
});
