<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import type { Component } from "vue";
defineProps<{ label: string; icon?: Component; active?: boolean; detail?: string }>();
</script>

<template>
  <button
    type="button"
    :aria-current="active ? 'page' : undefined"
    class="flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-start text-sm transition"
    :class="active ? 'bg-surface text-fg shadow-sm ring-1 ring-line' : 'text-fg-muted hover:bg-surface-2 hover:text-fg'"
  >
    <slot name="leading"><component :is="icon" v-if="icon" class="h-4 w-4 shrink-0" /></slot>
    <span class="min-w-0 flex-1">
      <span class="block truncate font-medium">{{ label }}</span>
      <span v-if="detail" class="block truncate text-xs text-fg-subtle">{{ detail }}</span>
    </span>
    <slot name="trailing" />
  </button>
</template>
