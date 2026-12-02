<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// One value in the JSON tree; objects and arrays fold open and closed.
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { ChevronRight } from "@lucide/vue";

const LIMIT = 300;
const props = defineProps<{ name?: string | number; value: unknown; depth: number }>();
const { t } = useI18n();
const open = ref(props.depth < 2);
const limit = ref(LIMIT);

const isArray = computed(() => Array.isArray(props.value));
const isObject = computed(() => props.value !== null && typeof props.value === "object");
const entries = computed(() => (isObject.value ? Object.entries(props.value as object) : []));
const shown = computed(() => entries.value.slice(0, limit.value));
const summary = computed(() =>
  isArray.value ? t("viewer.items", entries.value.length) : t("viewer.keys", entries.value.length),
);
const tone = computed(() => {
  const v = props.value;
  if (v === null) return "text-fg-subtle";
  if (typeof v === "string") return "text-[rgb(var(--chat-hl-string))]";
  if (typeof v === "number") return "text-[rgb(var(--chat-hl-number))]";
  if (typeof v === "boolean") return "text-[rgb(var(--chat-hl-keyword))]";
  return "";
});
const literal = computed(() => (typeof props.value === "string" ? JSON.stringify(props.value) : String(props.value)));
</script>

<template>
  <li class="leading-[1.75]">
    <template v-if="isObject">
      <button
        class="-ms-5 inline-flex items-center gap-1 rounded text-start hover:bg-surface-2"
        :aria-expanded="open"
        data-testid="json-toggle"
        @click="open = !open"
      >
        <ChevronRight class="h-4 w-4 text-fg-subtle transition-transform rtl:-scale-x-100" :class="open && 'rotate-90 rtl:-rotate-90'" />
        <span v-if="name !== undefined" class="text-[rgb(var(--chat-hl-title))]">{{ typeof name === "number" ? name : JSON.stringify(name) }}</span>
        <span v-if="name !== undefined" class="text-fg-subtle">:</span>
        <span class="text-fg-subtle">{{ isArray ? "[" : "{" }}</span>
        <span v-if="!open" class="rounded bg-surface-2 px-1.5 text-[11.5px] text-fg-muted">{{ summary }}</span>
        <span v-if="!open" class="text-fg-subtle">{{ isArray ? "]" : "}" }}</span>
      </button>
      <template v-if="open">
        <ul class="ms-2 border-s border-line/80 ps-5">
          <JsonNode v-for="[key, child] in shown" :key="key" :name="isArray ? Number(key) : key" :value="child" :depth="depth + 1" />
          <li v-if="entries.length > limit">
            <button class="text-[12px] font-medium text-accent hover:underline" @click="limit += LIMIT">… {{ summary }}</button>
          </li>
        </ul>
        <span class="text-fg-subtle">{{ isArray ? "]" : "}" }}</span>
      </template>
    </template>
    <template v-else>
      <span v-if="name !== undefined" class="text-[rgb(var(--chat-hl-title))]">{{ typeof name === "number" ? name : JSON.stringify(name) }}</span>
      <span v-if="name !== undefined" class="text-fg-subtle">: </span>
      <span :class="tone" class="break-all">{{ literal }}</span>
    </template>
  </li>
</template>
