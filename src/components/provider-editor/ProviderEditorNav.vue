<script setup lang="ts">
import { computed, ref, watch } from "vue";
import type { ProviderEditorSection } from "../../composables/provider-editor-shared";
import type { ProviderEditorNavItem } from "../../composables/useProviderEditorSections";
import "../../styles/modules/surfaces/nav-rail.css";

const props = withDefaults(
  defineProps<{
    items: ProviderEditorNavItem[];
    active: ProviderEditorSection;
    /// 新建中转站时默认只展开「基础信息 / 认证凭据」，其余高级分区收进可展开分组，
    /// 避免首次接入被 6~7 个分区吓退；已有站点编辑时直接展示全部分区。
    creating?: boolean;
  }>(),
  { creating: false },
);

const emit = defineEmits<{
  select: [section: ProviderEditorSection];
}>();

const ESSENTIAL_SECTIONS = new Set<ProviderEditorSection>(["basics", "credentials"]);
const advancedExpanded = ref(false);

const essentialItems = computed(() =>
  props.creating
    ? props.items.filter((item) => ESSENTIAL_SECTIONS.has(item.id))
    : props.items,
);
const advancedItems = computed(() =>
  props.creating
    ? props.items.filter((item) => !ESSENTIAL_SECTIONS.has(item.id))
    : [],
);

watch(
  () => [props.creating, props.active] as const,
  ([creating, active]) => {
    if (!creating) {
      advancedExpanded.value = false;
      return;
    }
    if (!ESSENTIAL_SECTIONS.has(active)) {
      advancedExpanded.value = true;
    }
  },
  { immediate: true },
);
</script>

<template>
  <nav class="surface-nav provider-editor-nav" aria-label="编辑分区">
    <button
      v-for="(item, index) in essentialItems"
      :key="item.id"
      type="button"
      class="surface-nav-item"
      :class="{ 'is-active': item.id === active }"
      :aria-current="item.id === active ? 'page' : undefined"
      @click="emit('select', item.id)"
    >
      <span class="surface-nav-index" aria-hidden="true">{{ String(index + 1).padStart(2, "0") }}</span>
      <span class="surface-nav-copy">
        <strong>{{ item.title }}</strong>
        <small>{{ item.summary }}</small>
      </span>
    </button>

    <template v-if="advancedItems.length > 0">
      <button
        type="button"
        class="surface-nav-group-toggle"
        :aria-expanded="advancedExpanded"
        @click="advancedExpanded = !advancedExpanded"
      >
        <span>高级设置（可选 · {{ advancedItems.length }} 项）</span>
        <small>{{ advancedExpanded ? "收起" : "展开" }}</small>
      </button>
      <template v-if="advancedExpanded">
        <button
          v-for="(item, index) in advancedItems"
          :key="item.id"
          type="button"
          class="surface-nav-item"
          :class="{ 'is-active': item.id === active }"
          :aria-current="item.id === active ? 'page' : undefined"
          @click="emit('select', item.id)"
        >
          <span class="surface-nav-index" aria-hidden="true">{{ String(essentialItems.length + index + 1).padStart(2, "0") }}</span>
          <span class="surface-nav-copy">
            <strong>{{ item.title }}</strong>
            <small>{{ item.summary }}</small>
          </span>
        </button>
      </template>
    </template>
  </nav>
</template>
