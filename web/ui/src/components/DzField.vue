<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
defineProps<{ label: string; hint?: string; error?: string; for?: string }>();
</script>

<template>
  <div class="space-y-1.5">
    <label :for="$props.for" class="block text-sm font-medium text-fg">{{ label }}</label>
    <slot />
    <p v-if="error" class="text-[13px] text-danger" role="alert">{{ error }}</p>
    <p v-else-if="hint" class="text-[13px] text-fg-subtle">{{ hint }}</p>
  </div>
</template>
