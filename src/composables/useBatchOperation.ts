import { onScopeDispose, ref, type Ref } from "vue";
import { Message } from "@arco-design/web-vue";
import { Channel } from "../api/transport.ts";
import {
  cancelProviderRefresh,
  refreshAllProvidersWithProgress,
  type ProviderBatchOperation,
  type ProviderBatchProgressEvent,
  type ProviderBatchProgressItem,
} from "../api/batch-operation";
import type { Provider } from "../stores/providers";

interface UseBatchOperationOptions {
  providers: Ref<Provider[]>;
  replaceProviders: (providers: Provider[]) => void;
  upsertProviders: (providers: Provider[]) => void;
  setRefreshInProgress?: (value: boolean) => void;
  refreshCliRuntime?: () => Promise<unknown>;
}

export function useBatchOperation(options: UseBatchOperationOptions) {
  const operation = ref<ProviderBatchOperation | null>(null);
  const running = ref(false);
  const visible = ref(false);
  const items = ref<ProviderBatchProgressItem[]>([]);
  /// 后端已受理、但还在等自动刷新释放刷新闸门时的说明。
  const waitingReason = ref("");
  const error = ref("");
  const startedAt = ref<number | null>(null);
  const finishedAt = ref<number | null>(null);
  const completed = ref(false);
  const canceling = ref(false);
  const cancelled = ref(false);
  const selective = ref(false);
  let runSequence = 0;
  let disposed = false;
  let cancelWait: (() => void) | undefined;
  const refreshing = new Map<
    string,
    {
      revision: number;
      status: Provider["runtime"]["status"];
      errorMessage: Provider["runtime"]["errorMessage"];
    }
  >();

  function updateItem(next: ProviderBatchProgressItem) {
    const index = items.value.findIndex(
      (item) => item.providerId === next.providerId,
    );
    if (index < 0) {
      items.value = [...items.value, next];
      return;
    }
    const nextItems = [...items.value];
    nextItems[index] = next;
    items.value = nextItems;
  }

  function markProviderRefreshing(id: string) {
    const provider = options.providers.value.find(
      (item) => item.identity.id === id,
    );
    if (!provider?.runtime.enabled || provider.runtime.status === "syncing")
      return;
    refreshing.set(id, {
      revision: provider.revision,
      status: provider.runtime.status,
      errorMessage: provider.runtime.errorMessage,
    });
    options.replaceProviders(
      options.providers.value.map((item) =>
        item.identity.id === id
          ? {
              ...item,
              runtime: {
                ...item.runtime,
                status: "syncing",
                errorMessage: null,
              },
            }
          : item,
      ),
    );
  }

  function releaseProvider(id: string, failure?: string) {
    const previous = refreshing.get(id);
    refreshing.delete(id);
    if (!previous) return;
    options.replaceProviders(
      options.providers.value.map((provider) => {
        // A save, deletion or newer response takes ownership of the card. Only
        // undo the transient state written by this particular refresh attempt.
        if (
          provider.identity.id !== id ||
          provider.revision !== previous.revision ||
          provider.runtime.status !== "syncing"
        )
          return provider;
        return {
          ...provider,
          runtime: {
            ...provider.runtime,
            status: failure ? "error" : previous.status,
            errorMessage: failure ?? previous.errorMessage,
          },
        };
      }),
    );
  }

  function releaseRefreshing(failure?: string) {
    for (const id of refreshing.keys()) releaseProvider(id, failure);
  }

  function handleEvent(event: ProviderBatchProgressEvent) {
    if (event.data.operation !== operation.value) return;
    if (event.event === "queued") {
      waitingReason.value = event.data.reason;
      return;
    }
    if (event.event === "started") {
      waitingReason.value = "";
      items.value = event.data.items;
      return;
    }
    if (event.event === "providerStarted") {
      const current = items.value.find(
        (item) => item.providerId === event.data.item.providerId,
      );
      if (current && ["success", "failed", "skipped"].includes(current.status))
        return;
      updateItem(event.data.item);
      markProviderRefreshing(event.data.item.providerId);
      return;
    }
    if (event.event === "providerFinished") {
      if (event.data.provider) options.upsertProviders([event.data.provider]);
      releaseProvider(
        event.data.item.providerId,
        event.data.item.status === "failed" && !event.data.provider
          ? event.data.item.message
          : undefined,
      );
      updateItem(event.data.item);
      return;
    }
    completed.value = true;
  }

  function markCommandFailure(message: string) {
    releaseRefreshing(message);
    items.value = items.value.map((item) =>
      ["pending", "running"].includes(item.status)
        ? { ...item, status: "failed", message: `刷新中断：${message}` }
        : item,
    );
  }

  async function runRefresh(ids?: string[]) {
    if (disposed) return;
    if (running.value) {
      visible.value = true;
      return;
    }
    const targetIds = ids?.length ? Array.from(new Set(ids)) : undefined;
    const candidates = targetIds
      ? options.providers.value.filter((provider) => targetIds.includes(provider.identity.id))
      : options.providers.value;
    // 后端跳过未启用的中转站；没有任何可刷新的站点时不要弹出一个永远停在
    // 0 / 0 的进度窗口，直接说明为什么没有开始。
    if (!candidates.some((provider) => provider.runtime.enabled)) {
      Message.info(
        targetIds
          ? "当前筛选结果中没有已启用的中转站可刷新"
          : "没有已启用的中转站可刷新",
      );
      return;
    }

    const sequence = ++runSequence;
    operation.value = "refresh";
    selective.value = Boolean(targetIds);
    running.value = true;
    visible.value = true;
    completed.value = false;
    error.value = "";
    waitingReason.value = "";
    items.value = [];
    startedAt.value = Date.now();
    finishedAt.value = null;
    canceling.value = false;
    cancelled.value = false;
    options.setRefreshInProgress?.(true);

    // Bound a silent IPC/backend stall without imposing a total time limit on
    // large batches. Each genuine progress event renews the waiting period.
    let timeoutId: ReturnType<typeof setTimeout> | undefined;
    let rejectWait!: (error: Error) => void;
    const timeout = new Promise<never>((_resolve, reject) => {
      rejectWait = reject;
    });
    const clearDeadline = () => globalThis.clearTimeout(timeoutId);
    const renewDeadline = () => {
      clearDeadline();
      timeoutId = globalThis.setTimeout(
        () => rejectWait(new Error("刷新进度长时间未更新，请重试")),
        180_000,
      );
    };
    cancelWait = () => {
      clearDeadline();
      rejectWait(new Error("刷新界面已关闭"));
    };
    renewDeadline();

    try {
      const channel = new Channel<ProviderBatchProgressEvent>((event) => {
        if (
          disposed ||
          sequence !== runSequence ||
          !running.value ||
          event.data.operation !== operation.value
        )
          return;
        renewDeadline();
        handleEvent(event);
      });
      const result = await Promise.race([
        refreshAllProvidersWithProgress(channel, targetIds),
        timeout,
      ]);
      if (sequence !== runSequence) return;
      options.upsertProviders(result.updatedProviders);
      // The command response may arrive before the channel finishes delivering
      // large provider views. Its final rows close that race deterministically.
      items.value = result.items;
      completed.value = true;
      // Runtime discovery is independent of provider refresh completion.
      void Promise.resolve()
        .then(() => options.refreshCliRuntime?.())
        .catch(() => {});
    } catch (cause) {
      if (sequence !== runSequence) return;
      completed.value = false;
      error.value = cause instanceof Error ? cause.message : String(cause);
      markCommandFailure(error.value);
      Message.error(`刷新失败：${error.value}`);
    } finally {
      clearDeadline();
      if (sequence === runSequence) {
        cancelWait = undefined;
        releaseRefreshing();
        running.value = false;
        canceling.value = false;
        waitingReason.value = "";
        finishedAt.value = Date.now();
        options.setRefreshInProgress?.(false);
      }
    }
  }

  /// 取消只阻止尚未开始的中转站；在途请求由 Rust 收尾，界面等最终结果
  /// 回来后再释放忙碌状态，避免下一次刷新撞上刷新闸门。
  async function cancelRefresh() {
    if (!running.value || canceling.value) return;
    canceling.value = true;
    try {
      await cancelProviderRefresh();
      cancelled.value = true;
    } catch (cause) {
      canceling.value = false;
      Message.error(
        `取消刷新失败：${cause instanceof Error ? cause.message : String(cause)}`,
      );
    }
  }

  onScopeDispose(() => {
    disposed = true;
    runSequence++;
    cancelWait?.();
    cancelWait = undefined;
    releaseRefreshing();
    running.value = false;
    visible.value = false;
    options.setRefreshInProgress?.(false);
  });

  async function retryFailed() {
    if (running.value) return;
    const failedIds = items.value
      .filter((item) => item.status === "failed")
      .map((item) => item.providerId);
    if (!failedIds.length) return;
    await runRefresh(failedIds);
  }

  return {
    operation,
    running,
    visible,
    items,
    waitingReason,
    error,
    startedAt,
    finishedAt,
    completed,
    canceling,
    cancelled,
    selective,
    runRefresh,
    retryFailed,
    cancelRefresh,
  };
}
