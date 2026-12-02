<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import type { Component } from "vue";
defineProps<{ title: string; icon?: Component }>();
</script>

<template>
  <div class="flex flex-col items-center px-6 py-14 text-center">
    <div v-if="icon" class="mb-4 grid h-12 w-12 place-items-center rounded-2xl bg-accent-soft text-accent">
      <component :is="icon" class="h-6 w-6" />
    </div>
    <h3 class="text-base font-semibold tracking-tight">{{ title }}</h3>
    <p class="mt-1.5 max-w-sm text-sm text-fg-muted"><slot /></p>
    <div v-if="$slots.actions" class="mt-5 flex gap-2"><slot name="actions" /></div>
  </div>
</template>
