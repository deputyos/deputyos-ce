<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { CircleAlert, CircleCheck, Info, X } from "@lucide/vue";
import { toasts, dismissToast } from "../toast";
</script>

<template>
  <div class="pointer-events-none fixed bottom-4 end-4 z-50 flex w-[22rem] max-w-[calc(100vw-2rem)] flex-col gap-2" aria-live="polite">
    <div
      v-for="toast in toasts"
      :key="toast.id"
      class="pointer-events-auto flex animate-dz-in items-start gap-3 rounded-xl border border-line bg-surface p-3.5 text-sm shadow-dz-lg"
      :role="toast.tone === 'error' ? 'alert' : 'status'"
    >
      <CircleAlert v-if="toast.tone === 'error'" class="mt-0.5 h-4 w-4 shrink-0 text-danger" />
      <CircleCheck v-else-if="toast.tone === 'success'" class="mt-0.5 h-4 w-4 shrink-0 text-success" />
      <Info v-else class="mt-0.5 h-4 w-4 shrink-0 text-info" />
      <p class="flex-1 text-fg">{{ toast.message }}</p>
      <button class="rounded p-0.5 text-fg-subtle hover:text-fg" aria-label="Dismiss" @click="dismissToast(toast.id)">
        <X class="h-3.5 w-3.5" />
      </button>
    </div>
  </div>
</template>
