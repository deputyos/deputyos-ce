<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
const model = defineModel<string>({ default: "" });
defineProps<{ placeholder?: string; type?: string; id?: string; invalid?: boolean }>();
</script>

<template>
  <input
    :id="id"
    v-model="model"
    :type="type || 'text'"
    :placeholder="placeholder"
    :aria-invalid="invalid || undefined"
    class="h-10 w-full rounded-lg border border-line bg-surface px-3 text-sm text-fg shadow-sm outline-none transition placeholder:text-fg-subtle focus:border-accent focus:ring-4 focus:ring-accent/15 aria-[invalid=true]:border-danger"
  />
</template>
