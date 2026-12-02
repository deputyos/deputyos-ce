<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
withDefaults(defineProps<{ tone?: "neutral" | "accent" | "success" | "warning" | "danger" | "info" }>(), {
  tone: "neutral",
});
</script>

<template>
  <span
    class="inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-xs font-medium"
    :class="{
      neutral: 'bg-surface-2 text-fg-muted',
      accent: 'bg-accent-soft text-accent',
      success: 'bg-success-soft text-success',
      warning: 'bg-warning-soft text-warning',
      danger: 'bg-danger-soft text-danger',
      info: 'bg-info-soft text-info',
    }[tone]"
  >
    <slot />
  </span>
</template>
