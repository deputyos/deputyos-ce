<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
withDefaults(defineProps<{ padded?: boolean; interactive?: boolean; as?: string }>(), {
  padded: true,
  as: "section",
});
</script>

<template>
  <component
    :is="as"
    class="rounded-dz border border-line bg-surface shadow-dz"
    :class="[padded && 'p-5', interactive && 'transition hover:-translate-y-px hover:border-line-strong']"
  >
    <slot />
  </component>
</template>
