//! 前端唯一的宿主通道。
//!
//! 桌面版走 Tauri IPC，浏览器版走 HTTP RPC 与 WebSocket 事件流。调用方仍然
//! 使用 `invoke` / `listen` / `Channel` 这组名字，因此页面代码不需要区分
//! 当前运行在哪种宿主里。

import { invoke as tauriInvoke, Channel as TauriChannel } from "@tauri-apps/api/core";
import {
  listen as tauriListen,
  type EventCallback,
  type UnlistenFn,
} from "@tauri-apps/api/event";

/** 浏览器版：没有 Tauri 注入的内部对象。 */
export const isWebHost = !("__TAURI_INTERNALS__" in globalThis);

/** 浏览器版里由服务端推送的进度通道。 */
interface WebChannelMarker {
  readonly __webChannel: true;
  deliver(message: unknown): void;
}

export interface Channel<T> {
  onmessage?: (message: T) => void;
}

class WebChannel<T> implements WebChannelMarker {
  readonly __webChannel = true as const;
  onmessage?: (message: T) => void;

  constructor(onmessage?: (message: T) => void) {
    this.onmessage = onmessage;
  }

  deliver(message: unknown): void {
    this.onmessage?.(message as T);
  }
}

export const Channel: new <T>(onmessage?: (message: T) => void) => Channel<T> =
  isWebHost
    ? (WebChannel as unknown as new <T>(
        onmessage?: (message: T) => void,
      ) => Channel<T>)
    : (TauriChannel as unknown as new <T>(
        onmessage?: (message: T) => void,
      ) => Channel<T>);

/** 命令用到的进度通道与事件名；服务端把进度当作普通事件推送。 */
const channelEvents: Record<string, string> = {
  refresh_all_providers_with_progress: "provider-batch-progress",
  get_agent_asset_catalog: "agent-asset-catalog-progress",
  read_agent_catalog_content: "agent-catalog-content-progress",
  get_agent_projects: "agent-project-progress",
};

/// 浏览器会话标识：区分同一站点下不同标签页的资产访问身份。
const clientId = (() => {
  if (!isWebHost || typeof crypto === "undefined" || typeof sessionStorage === "undefined") {
    return "web";
  }
  try {
    const stored = sessionStorage.getItem("balancehub-client");
    if (stored) return stored;
    const id = crypto.randomUUID().replace(/-/g, "");
    sessionStorage.setItem("balancehub-client", id);
    return id;
  } catch {
    return "web";
  }
})();

type Listener = (payload: unknown) => void;

const listeners = new Map<string, Set<Listener>>();
const channelTargets = new Map<string, Set<WebChannelMarker>>();
let socket: WebSocket | null = null;
let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let reconnectDelay = 1_000;
// 服务端每 25 秒发一条心跳；超过这个时间没有任何帧，说明连接很可能已被
// 网络设备静默断开，浏览器却还没收到 close。
const HEARTBEAT_TIMEOUT_MS = 60_000;
let lastFrameAt = 0;
let watchdog: ReturnType<typeof setInterval> | null = null;
let hasConnectedOnce = false;

function eventSocketUrl(): string {
  const scheme = location.protocol === "https:" ? "wss:" : "ws:";
  // 客户端标识随连接上报：服务端据此只把进度发给本标签页，并在断开后回收身份。
  return `${scheme}//${location.host}/events?client=${encodeURIComponent(clientId)}`;
}

function dispatch(event: string, payload: unknown) {
  for (const listener of listeners.get(event) ?? []) {
    try {
      listener(payload);
    } catch (error) {
      console.error(`事件 ${event} 处理失败`, error);
    }
  }
  for (const channel of channelTargets.get(event) ?? []) {
    try {
      channel.deliver(payload);
    } catch (error) {
      console.error(`进度通道 ${event} 处理失败`, error);
    }
  }
}

function ensureSocket() {
  if (socket && socket.readyState <= WebSocket.OPEN) return;
  // 没有浏览器定位能力的环境（测试、非浏览器宿主）不建立事件流。
  if (typeof WebSocket === "undefined" || typeof location === "undefined") return;
  // 被替换的连接可能稍后才派发 close 事件。所有回调都必须确认自己仍属于
  // 当前连接，否则旧连接会把新连接的引用和心跳一起清掉，随后再建出第二条
  // 事件流，同一条事件被投递多次。
  const next = new WebSocket(eventSocketUrl());
  socket = next;
  lastFrameAt = Date.now();
  if (watchdog !== null) clearInterval(watchdog);
  watchdog = setInterval(() => {
    if (socket !== next) return;
    if (Date.now() - lastFrameAt <= HEARTBEAT_TIMEOUT_MS) return;
    // 主动关闭会走正常的断线重连，而不是继续显示一份已经过期的状态。
    next.close();
  }, 20_000);
  next.onopen = () => {
    if (socket !== next) return;
    reconnectDelay = 1_000;
    lastFrameAt = Date.now();
    // 断线期间后端可能已经产生新状态；通知订阅方做一次补偿刷新。
    if (hasConnectedOnce) dispatch("balancehub-events-reconnected", null);
    hasConnectedOnce = true;
  };
  next.onmessage = (message) => {
    if (socket !== next) return;
    lastFrameAt = Date.now();
    if (typeof message.data !== "string") return;
    try {
      const body = JSON.parse(message.data) as { event?: string; payload?: unknown };
      if (typeof body.event === "string") dispatch(body.event, body.payload);
    } catch {
      // 非 JSON 帧不是本应用的协议内容，直接忽略。
    }
  };
  next.onclose = () => {
    if (socket !== next) return;
    socket = null;
    if (watchdog !== null) {
      clearInterval(watchdog);
      watchdog = null;
    }
    if (hasConnectedOnce) dispatch("balancehub-events-disconnected", null);
    if (reconnectTimer !== null) return;
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      if (listeners.size > 0) ensureSocket();
    }, reconnectDelay);
    reconnectDelay = Math.min(reconnectDelay * 2, 30_000);
  };
}

async function rpcCall<T>(command: string, args: Record<string, unknown>): Promise<T> {
  const channels = Object.entries(args).filter(
    (entry): entry is [string, WebChannelMarker] =>
      Boolean(entry[1]) && (entry[1] as WebChannelMarker).__webChannel === true,
  );
  const event = channelEvents[command];
  if (event) {
    for (const [, channel] of channels) {
      const set = channelTargets.get(event) ?? new Set<WebChannelMarker>();
      set.add(channel);
      channelTargets.set(event, set);
    }
  }
  const payload = Object.fromEntries(
    Object.entries(args).filter(([, value]) => !(value as WebChannelMarker)?.__webChannel),
  );
  try {
    const response = await fetch("/rpc", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-balancehub-client": clientId,
      },
      body: JSON.stringify({ command, args: payload }),
    });
    const body = (await response.json().catch(() => ({}))) as {
      ok?: boolean;
      data?: T;
      error?: string;
    };
    if (!response.ok || body.ok === false) {
      throw body.error || `命令 ${command} 失败（HTTP ${response.status}）`;
    }
    return body.data as T;
  } finally {
    for (const [, channel] of channels) {
      channelTargets.get(event)?.delete(channel);
    }
  }
}

export async function invoke<T>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  if (!isWebHost) return tauriInvoke<T>(command, args);
  return rpcCall<T>(command, args);
}

export function listen<T>(
  event: string,
  handler: EventCallback<T>,
): Promise<UnlistenFn> {
  if (!isWebHost) return tauriListen<T>(event, handler);
  const listener: Listener = (payload) => handler({ event, id: 0, payload: payload as T });
  const set = listeners.get(event) ?? new Set<Listener>();
  set.add(listener);
  listeners.set(event, set);
  ensureSocket();
  return Promise.resolve(() => {
    set.delete(listener);
  });
}

export type { UnlistenFn };
