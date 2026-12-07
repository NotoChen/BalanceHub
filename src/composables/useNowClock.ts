import { onScopeDispose, ref, toValue, watch, type MaybeRefOrGetter, type Ref } from "vue";

/**
 * 按需驱动的当前时间戳：
 * - 仅在 `active` 为真且页面可见（非 `document.hidden`）时运行定时器；
 * - 切到后台或任务结束时立即停止，避免组件在后台或终态空转每秒重渲染。
 */
export function useNowClock(
  active: MaybeRefOrGetter<boolean> = true,
  intervalMs = 1_000,
): Ref<number> {
  const now = ref(Date.now());
  let timer: ReturnType<typeof globalThis.setInterval> | null = null;
  let disposed = false;

  const isDocumentHidden = () =>
    typeof document !== "undefined" && document.visibilityState === "hidden";

  function stop() {
    if (timer !== null) {
      globalThis.clearInterval(timer);
      timer = null;
    }
  }

  function sync() {
    if (disposed || !toValue(active) || isDocumentHidden()) {
      stop();
      return;
    }
    now.value = Date.now();
    if (timer === null) {
      timer = globalThis.setInterval(() => {
        if (disposed || !toValue(active) || isDocumentHidden()) {
          stop();
          return;
        }
        now.value = Date.now();
      }, intervalMs);
    }
  }

  const onVisibilityChange = () => {
    sync();
  };

  if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
    document.addEventListener("visibilitychange", onVisibilityChange);
  }

  watch(
    () => Boolean(toValue(active)),
    () => {
      sync();
    },
    { immediate: true },
  );

  onScopeDispose(() => {
    disposed = true;
    stop();
    if (typeof document !== "undefined" && typeof document.removeEventListener === "function") {
      document.removeEventListener("visibilitychange", onVisibilityChange);
    }
  });

  return now;
}
