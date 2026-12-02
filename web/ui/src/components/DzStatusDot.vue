<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
withDefaults(defineProps<{ status: "running" | "starting" | "paused" | "stopped" | "offline" | "error" | "attention" }>(), {});
</script>

<template>
  <span class="relative inline-flex h-2.5 w-2.5 shrink-0" aria-hidden="true">
    <span
      v-if="status === 'running' || status === 'starting'"
      class="absolute inset-0 rounded-full opacity-60"
      :class="[status === 'running' ? 'bg-success' : 'bg-accent', status === 'starting' ? 'animate-dz-pulse' : 'animate-ping [animation-duration:2.4s]']"
    />
    <span
      class="relative inline-flex h-2.5 w-2.5 rounded-full"
      :class="{
        running: 'bg-success',
        starting: 'bg-accent',
        paused: 'bg-warning',
        stopped: 'bg-fg-subtle/60',
        offline: 'bg-fg-subtle/40',
        error: 'bg-danger',
        attention: 'bg-warning',
      }[status]"
    />
  </span>
</template>
