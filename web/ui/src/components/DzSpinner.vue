<!-- SPDX-License-Identifier: Apache-2.0 -->
<template>
  <svg class="dz-spinner animate-spin" viewBox="0 0 24 24" fill="none" aria-hidden="true">
    <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-opacity="0.2" stroke-width="3" />
    <path d="M21 12a9 9 0 0 0-9-9" stroke="currentColor" stroke-width="3" stroke-linecap="round" />
  </svg>
</template>

<style>
/* A sensible size when the caller gives none; zero specificity, so any
   size class (h-4 w-4, h-6 w-6, …) still wins. */
:where(.dz-spinner) {
  width: 1.25rem;
  height: 1.25rem;
}
</style>
