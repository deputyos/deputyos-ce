<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { useI18n } from "vue-i18n";
import DzSpinner from "@deputyos-ce/ui/src/components/DzSpinner.vue";
const { t } = useI18n();
</script>

<template>
  <div class="flex h-full flex-col items-center justify-center gap-3 text-[13px] text-fg-subtle" role="status">
    <DzSpinner class="h-6 w-6" />
    {{ t("viewer.loading") }}
  </div>
</template>
