<script setup lang="ts">
import { Keyboard } from "@lucide/vue";

defineProps<{
  visible: boolean;
}>();

const emit = defineEmits<{
  close: [];
}>();

const isMac =
  typeof navigator !== "undefined" &&
  /mac|iphone|ipad/i.test(navigator.platform || navigator.userAgent);
const mod = isMac ? "⌘" : "Ctrl";

const sections = [
  {
    title: "命令与高频面板",
    items: [
      { keys: [mod, "K"], label: "打开全局命令面板（跳转站点、工作台或网关快捷启动）" },
      { keys: [mod, "G"], label: "打开内置本地路由网关抽屉" },
      { keys: [mod, "I"], label: "打开待处理与异常自愈中心" },
      { keys: [mod, ","], label: "打开应用设置" },
      { keys: ["?"], label: "打开快捷键速查表" },
    ],
  },
  {
    title: "视图与搜索",
    items: [
      { keys: [mod, "1"], label: "切换到中转站主看板" },
      { keys: [mod, "2"], label: "切换到 Agent 工作台" },
      { keys: [mod, "F"], label: "聚焦顶部搜索框" },
      { keys: ["Esc"], label: "清空搜索、退出多选模式或关闭弹出面板" },
    ],
  },
  {
    title: "中转站与 CLI 快捷操作",
    items: [
      { keys: [mod, "N"], label: "新建中转站 / API Key" },
      { keys: ["Alt", "点击"], label: "启动临时 CLI 时强制弹出命令预览（覆盖跳过预览偏好）" },
      { keys: ["右键卡片"], label: "打开快捷菜单（刷新、签到、置顶、加入网关路由组）" },
    ],
  },
];
</script>

<template>
  <a-modal
    :visible="visible"
    :footer="false"
    :width="520"
    class="shortcuts-modal"
    @cancel="emit('close')"
  >
    <template #title>
      <div class="shortcuts-title">
        <Keyboard :size="16" />
        <span>全局快捷键速查</span>
      </div>
    </template>

    <div class="shortcuts-body">
      <section v-for="section in sections" :key="section.title" class="shortcuts-section">
        <h4>{{ section.title }}</h4>
        <div class="shortcuts-list">
          <div v-for="item in section.items" :key="item.label" class="shortcuts-row">
            <span class="shortcuts-label">{{ item.label }}</span>
            <span class="shortcuts-keys">
              <kbd v-for="k in item.keys" :key="k">{{ k }}</kbd>
            </span>
          </div>
        </div>
      </section>
    </div>
  </a-modal>
</template>

<style scoped>
.shortcuts-title {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  font-weight: 600;
}

.shortcuts-body {
  display: flex;
  flex-direction: column;
  gap: 16px;
}

.shortcuts-section h4 {
  margin: 0 0 8px;
  font-size: 12px;
  font-weight: 600;
  color: var(--text-tertiary);
}

.shortcuts-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.shortcuts-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 7px 10px;
  border-radius: 8px;
  background: var(--bg-subtle);
  font-size: 12.5px;
  color: var(--text-primary);
}

.shortcuts-label {
  min-width: 0;
  flex: 1;
}

.shortcuts-keys {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  flex-shrink: 0;
}

.shortcuts-keys kbd {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 22px;
  height: 22px;
  padding: 0 6px;
  border-radius: 6px;
  border: 1px solid var(--border-subtle);
  background: var(--bg-surface);
  box-shadow: 0 1px 0 var(--border-subtle);
  font-family: inherit;
  font-size: 11px;
  font-weight: 600;
  color: var(--text-secondary);
}
</style>
