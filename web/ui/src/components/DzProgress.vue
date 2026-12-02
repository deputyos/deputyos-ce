<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
defineProps<{ value?: number | null; label: string }>();
</script>

<template>
  <div
    class="relative h-1.5 w-full overflow-hidden rounded-full bg-surface-3"
    role="progressbar"
    :aria-label="label"
    :aria-valuenow="value == null ? undefined : Math.round(value * 100)"
    aria-valuemin="0"
    aria-valuemax="100"
  >
    <div v-if="value == null" class="absolute inset-y-0 w-1/3 animate-dz-indeterminate rounded-full bg-accent" />
    <div v-else class="h-full rounded-full bg-accent transition-[width] duration-300" :style="{ width: `${Math.max(2, Math.min(100, value * 100))}%` }" />
  </div>
</template>
