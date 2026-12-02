<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import DzSpinner from "./DzSpinner.vue";

withDefaults(
  defineProps<{
    variant?: "primary" | "secondary" | "ghost" | "danger";
    size?: "sm" | "md" | "lg";
    loading?: boolean;
    disabled?: boolean;
    type?: "button" | "submit";
    block?: boolean;
  }>(),
  { variant: "secondary", size: "md", type: "button" },
);
</script>

<template>
  <button
    :type="type"
    :disabled="disabled || loading"
    :aria-busy="loading || undefined"
    class="inline-flex select-none items-center justify-center gap-2 whitespace-nowrap rounded-lg font-medium transition-[background-color,border-color,color,box-shadow,transform] duration-150 active:scale-[0.98] disabled:pointer-events-none disabled:opacity-50"
    :class="[
      block && 'w-full',
      {
        sm: 'h-8 px-3 text-[13px]',
        md: 'h-9 px-3.5 text-sm',
        lg: 'h-11 px-5 text-[15px]',
      }[size],
      {
        primary: 'bg-accent text-accent-fg shadow-sm hover:bg-accent-hover',
        secondary: 'border border-line bg-surface text-fg shadow-sm hover:border-line-strong hover:bg-surface-2',
        ghost: 'text-fg-muted hover:bg-surface-2 hover:text-fg',
        danger: 'border border-danger/30 bg-danger-soft text-danger hover:border-danger/50',
      }[variant],
    ]"
  >
    <DzSpinner v-if="loading" class="h-4 w-4" />
    <slot name="icon" v-else />
    <slot />
  </button>
</template>
