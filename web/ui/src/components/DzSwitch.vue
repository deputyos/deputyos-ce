<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
const model = defineModel<boolean>({ required: true });
defineProps<{ label: string; description?: string; id?: string }>();
</script>

<template>
  <label class="flex cursor-pointer items-start justify-between gap-4">
    <span>
      <span class="block text-sm font-medium text-fg">{{ label }}</span>
      <span v-if="description" class="mt-0.5 block text-[13px] text-fg-subtle">{{ description }}</span>
    </span>
    <button
      :id="id"
      type="button"
      role="switch"
      :aria-checked="model"
      :aria-label="label"
      class="relative mt-0.5 inline-flex h-6 w-10 shrink-0 rounded-full transition"
      :class="model ? 'bg-accent' : 'bg-surface-3'"
      @click="model = !model"
    >
      <span class="absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition-transform" :class="model ? 'translate-x-[18px]' : 'translate-x-0.5'" />
    </button>
  </label>
</template>
