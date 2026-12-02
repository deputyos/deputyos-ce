<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
const model = defineModel<string>({ default: "" });
defineProps<{ options: { value: string; label: string; disabled?: boolean }[]; id?: string }>();
</script>

<template>
  <select
    :id="id"
    v-model="model"
    class="h-10 w-full appearance-none rounded-lg border border-line bg-surface bg-[length:16px] bg-[right_0.75rem_center] bg-no-repeat px-3 pe-9 rtl:bg-[left_0.75rem_center] text-sm text-fg shadow-sm outline-none focus:border-accent focus:ring-4 focus:ring-accent/15"
    style="background-image: url(&quot;data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%23888' stroke-width='2'%3E%3Cpath d='m6 9 6 6 6-6'/%3E%3C/svg%3E&quot;)"
  >
    <option v-for="option in options" :key="option.value" :value="option.value" :disabled="option.disabled">{{ option.label }}</option>
  </select>
</template>
