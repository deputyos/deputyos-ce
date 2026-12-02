<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
const model = defineModel<number>({ required: true });
defineProps<{ min: number; max: number; step?: number; id?: string; format?: (value: number) => string }>();
</script>

<template>
  <div class="flex items-center gap-3">
    <input
      :id="id"
      v-model.number="model"
      type="range"
      :min="min"
      :max="max"
      :step="step || 1"
      class="h-1.5 flex-1 cursor-pointer appearance-none rounded-full bg-surface-3 accent-[rgb(var(--dz-accent))]"
    />
    <output class="w-20 text-end font-mono text-sm tabular-nums text-fg">{{ format ? format(model) : model }}</output>
  </div>
</template>
