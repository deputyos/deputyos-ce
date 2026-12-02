<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import type { Component } from "vue";

const props = defineProps<{
  items: { id: string; label: string; icon?: Component; disabled?: boolean }[];
  label: string;
  /** Flow onto more rows instead of scrolling sideways (many tabs). */
  wrap?: boolean;
}>();
const model = defineModel<string>({ required: true });

function move(event: KeyboardEvent, index: number) {
  const forward = getComputedStyle(event.currentTarget as HTMLElement).direction === "rtl" ? "ArrowLeft" : "ArrowRight";
  const backward = forward === "ArrowRight" ? "ArrowLeft" : "ArrowRight";
  const step = event.key === forward ? 1 : event.key === backward ? -1 : 0;
  if (!step) return;
  const enabled = props.items.filter((item) => !item.disabled);
  const current = enabled.findIndex((item) => item.id === props.items[index].id);
  const next = enabled[(current + step + enabled.length) % enabled.length];
  model.value = next.id;
  (event.currentTarget as HTMLElement).parentElement
    ?.querySelector<HTMLElement>(`[data-tab="${next.id}"]`)
    ?.focus();
  (event.currentTarget as HTMLElement).parentElement
    ?.querySelector<HTMLElement>(`[data-tab="${next.id}"]`)
    ?.scrollIntoView({ block: "nearest", inline: "nearest" });
}
</script>

<template>
  <div
    role="tablist"
    :aria-label="label"
    class="max-w-full gap-1 rounded-lg bg-surface-2 p-1"
    :class="wrap ? 'flex flex-wrap' : 'inline-flex overflow-x-auto [scrollbar-width:thin]'"
  >
    <button
      v-for="(item, index) in items"
      :key="item.id"
      role="tab"
      :data-tab="item.id"
      :aria-selected="model === item.id"
      :tabindex="model === item.id ? 0 : -1"
      :disabled="item.disabled"
      class="inline-flex h-8 shrink-0 items-center gap-2 whitespace-nowrap rounded-md px-3 text-sm font-medium transition disabled:opacity-40"
      :class="model === item.id ? 'bg-surface text-fg shadow-sm' : 'text-fg-muted hover:text-fg'"
      @click="model = item.id"
      @keydown="move($event, index)"
    >
      <component :is="item.icon" v-if="item.icon" class="h-4 w-4" />
      {{ item.label }}
    </button>
  </div>
</template>
