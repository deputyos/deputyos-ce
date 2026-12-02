<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { ArrowRight, PlugZap, RotateCcw } from "@lucide/vue";
import DzSpinner from "@deputyos-ce/ui/src/components/DzSpinner.vue";
import { state, boot } from "../store";

const { t } = useI18n();
const name = computed(() => state.info?.platform.name ?? "");
// Only same-origin paths: setup_url comes from the server, but never follow it off-site.
const setupHref = computed(() => {
  const url = state.info?.setup_url || "/setup";
  return url.startsWith("/") && !url.startsWith("//") ? url : "/setup";
});
</script>

<template>
  <div class="flex flex-1 items-center justify-center px-6 pb-16">
    <DzSpinner v-if="state.infoState === 'loading'" class="h-6 w-6 text-fg-subtle" />
    <div v-else-if="state.infoState === 'error'" class="flex max-w-sm animate-dz-in flex-col items-center text-center" role="alert">
      <div class="mb-5 grid h-14 w-14 place-items-center rounded-2xl bg-danger-soft text-danger">
        <RotateCcw class="h-6 w-6" />
      </div>
      <h2 class="dz-display text-[1.5rem] font-semibold">{{ t("setup.errorTitle") }}</h2>
      <p class="mt-2 text-[15px] text-fg-muted">{{ t("setup.errorBody") }}</p>
      <button
        class="mt-6 inline-flex h-11 items-center gap-2 rounded-xl border border-line bg-surface px-5 text-[15px] font-medium shadow-sm hover:border-line-strong"
        @click="boot"
      >
        {{ t("setup.retry") }}
      </button>
    </div>
    <div v-else class="flex max-w-md animate-dz-in flex-col items-center text-center" data-testid="not-ready">
      <div class="relative mb-6">
        <div class="grid h-16 w-16 place-items-center rounded-[1.25rem] bg-accent-soft text-accent">
          <PlugZap class="h-7 w-7" />
        </div>
        <span class="absolute -end-1 -top-1 h-3.5 w-3.5 animate-dz-pulse rounded-full border-2 border-surface bg-signal" />
      </div>
      <h2 class="dz-display text-[1.65rem] font-semibold leading-tight">{{ t("setup.title", { name }) }}</h2>
      <p class="mt-3 text-[15px] leading-relaxed text-fg-muted">{{ t("setup.body") }}</p>
      <a
        :href="setupHref"
        class="mt-7 inline-flex h-11 items-center gap-2 rounded-xl bg-accent px-5 text-[15px] font-medium text-accent-fg shadow-sm transition-colors hover:bg-accent-hover"
        data-testid="setup-link"
      >
        {{ t("setup.action") }}
        <ArrowRight class="h-4 w-4 rtl:-scale-x-100" />
      </a>
    </div>
  </div>
</template>
