<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// The deputyOS mark: a "d" whose stem is an antenna sending a signal.
// `mono` draws it in the current text colour (no tile), for small chrome.
withDefaults(defineProps<{ size?: number; mono?: boolean; title?: string }>(), { size: 32, mono: false, title: "deputyOS" });
</script>

<template>
  <svg v-if="!mono" :width="size" :height="size" viewBox="0 0 512 512" role="img" :aria-label="title" class="shrink-0">
    <rect width="512" height="512" rx="120" fill="rgb(var(--dz-ink-tile, 15 22 38))" />
    <circle cx="214" cy="334" r="86" fill="none" stroke="#F7F4EE" stroke-width="48" />
    <rect x="276" y="150" width="48" height="270" rx="24" fill="#F7F4EE" />
    <circle cx="300" cy="104" r="28" fill="rgb(var(--dz-signal))" />
    <path d="M346 70a58 58 0 0 1 0 68" fill="none" stroke="rgb(var(--dz-signal))" stroke-width="20" stroke-linecap="round" />
    <path d="M382 42a102 102 0 0 1 0 124" fill="none" stroke="rgb(var(--dz-signal))" stroke-width="20" stroke-linecap="round" opacity="0.55" />
  </svg>
  <svg v-else :width="size" :height="size" viewBox="0 0 512 512" role="img" :aria-label="title" class="shrink-0" fill="none" stroke="currentColor">
    <circle cx="210" cy="334" r="90" stroke-width="56" />
    <rect x="272" y="150" width="56" height="274" rx="28" fill="currentColor" stroke="none" />
    <circle cx="300" cy="100" r="34" fill="rgb(var(--dz-signal))" stroke="none" />
    <path d="M350 64a62 62 0 0 1 0 74" stroke="rgb(var(--dz-signal))" stroke-width="26" stroke-linecap="round" />
    <path d="M390 34a106 106 0 0 1 0 134" stroke="rgb(var(--dz-signal))" stroke-width="26" stroke-linecap="round" />
  </svg>
</template>
