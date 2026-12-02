<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { Check } from "@lucide/vue";

defineProps<{
  name: string;
  tagline: string;
  monogram: string;
  hue: number;
  /** Image URL of the platform's own icon; the monogram is the fallback. */
  logo?: string;
  selected?: boolean;
  disabled?: boolean;
  note?: string;
}>();
defineEmits<{ select: [] }>();
</script>

<template>
  <button
    type="button"
    :disabled="disabled"
    :aria-pressed="selected"
    :aria-label="name"
    :title="tagline"
    class="group relative flex w-full items-start gap-3.5 rounded-dz border bg-surface p-4 text-start transition disabled:cursor-not-allowed disabled:opacity-55"
    :class="selected ? 'border-accent ring-4 ring-accent/15' : 'border-line hover:border-line-strong hover:bg-surface-2/60'"
    @click="$emit('select')"
  >
    <span v-if="logo" class="block h-11 w-11 shrink-0 overflow-hidden rounded-xl bg-white shadow-sm ring-1 ring-black/5" aria-hidden="true">
      <img :src="logo" alt="" class="h-full w-full object-cover" draggable="false" />
    </span>
    <span
      v-else
      class="grid h-11 w-11 shrink-0 place-items-center rounded-xl text-[15px] font-semibold text-white shadow-sm"
      :style="{ background: `linear-gradient(135deg, hsl(${hue} 80% 58%), hsl(${(hue + 40) % 360} 75% 46%))` }"
      aria-hidden="true"
      >{{ monogram }}</span
    >
    <span class="min-w-0 flex-1">
      <span class="block text-[15px] font-semibold tracking-tight text-fg">{{ name }}</span>
      <span class="mt-0.5 block text-[13px] leading-snug text-fg-muted">{{ tagline }}</span>
      <span v-if="note" class="mt-2 block text-xs text-fg-subtle">{{ note }}</span>
    </span>
    <span v-if="selected" class="absolute end-3 top-3 grid h-5 w-5 place-items-center rounded-full bg-accent text-accent-fg">
      <Check class="h-3 w-3" :stroke-width="3" />
    </span>
  </button>
</template>
