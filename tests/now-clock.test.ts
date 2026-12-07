import assert from "node:assert/strict";
import { effectScope, ref } from "vue";
import test from "node:test";
import { useNowClock } from "../src/composables/useNowClock.ts";

test("useNowClock starts only while active and stops immediately when deactivated", () => {
  let created = 0;
  let cleared = 0;
  const origSetInterval = globalThis.setInterval;
  const origClearInterval = globalThis.clearInterval;
  globalThis.setInterval = ((..._args: unknown[]) => {
    created += 1;
    return created as unknown as ReturnType<typeof setInterval>;
  }) as typeof setInterval;
  globalThis.clearInterval = ((_id: unknown) => {
    cleared += 1;
  }) as typeof clearInterval;

  try {
    const active = ref(false);
    const scope = effectScope();
    scope.run(() => {
      useNowClock(active, 1000);
    });
    assert.equal(created, 0, "inactive clock must not schedule a timer");

    active.value = true;
    // Vue flush is microtask-queued for non-sync watchers; trigger via flush microtask.
    return Promise.resolve().then(() => {
      assert.equal(created, 1);
      assert.equal(cleared, 0);

      active.value = false;
      return Promise.resolve().then(() => {
        assert.equal(cleared, 1, "deactivating clock must clear its timer");
        scope.stop();
      });
    });
  } finally {
    // Restore after async assertions inside a wrapper.
    void Promise.resolve()
      .then(() => Promise.resolve())
      .finally(() => {
        globalThis.setInterval = origSetInterval;
        globalThis.clearInterval = origClearInterval;
      });
  }
});
