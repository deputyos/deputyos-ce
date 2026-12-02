<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { CalendarDays, Code2, FileText, Lightbulb } from "@lucide/vue";
import { state, useSuggestion } from "../store";

const { t } = useI18n();
const name = computed(() => state.info?.platform.name ?? "");
const suggestions = computed(() => [
  { icon: FileText, title: t("empty.s1Title"), prompt: t("empty.s1Prompt") },
  { icon: CalendarDays, title: t("empty.s2Title"), prompt: t("empty.s2Prompt") },
  { icon: Lightbulb, title: t("empty.s3Title"), prompt: t("empty.s3Prompt") },
  { icon: Code2, title: t("empty.s4Title"), prompt: t("empty.s4Prompt") },
]);
</script>

<template>
  <div class="m-auto flex w-full animate-dz-in flex-col items-center py-8 text-center sm:py-10" data-testid="empty-thread">
    <div class="relative mb-6" aria-hidden="true">
      <svg width="56" height="56" viewBox="0 0 56 56" class="text-signal">
        <circle cx="28" cy="28" r="7" fill="currentColor" />
        <path d="M40 16a17 17 0 0 1 0 24" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" />
        <path d="M47 9a27 27 0 0 1 0 38" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" opacity="0.45" />
        <path d="M16 16a17 17 0 0 0 0 24" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" />
        <path d="M9 9a27 27 0 0 0 0 38" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" opacity="0.45" />
      </svg>
    </div>
    <h2 class="dz-display text-[1.75rem] font-semibold leading-tight sm:text-[2.35rem]">{{ t("empty.greeting") }}</h2>
    <p class="mt-2.5 max-w-md text-[15px] text-fg-muted">{{ t("empty.subtitle", { name }) }}</p>
    <ul class="mt-8 grid w-full grid-cols-2 gap-2 sm:mt-9 sm:gap-2.5">
      <li v-for="s in suggestions" :key="s.title">
        <button
          class="group flex h-full w-full flex-col items-start gap-2.5 rounded-2xl border border-line bg-surface p-3.5 text-start sm:flex-row sm:gap-3 sm:p-4 transition-[border-color,box-shadow,transform] hover:-translate-y-px hover:border-line-strong hover:shadow-dz"
          data-testid="suggestion"
          @click="useSuggestion(s.prompt)"
        >
          <span class="grid h-8 w-8 shrink-0 place-items-center rounded-lg bg-surface-2 text-fg-muted transition-colors group-hover:bg-accent-soft group-hover:text-accent">
            <component :is="s.icon" class="h-4 w-4" />
          </span>
          <span class="min-w-0">
            <span class="block text-[14px] font-medium text-fg">{{ s.title }}</span>
            <span class="mt-0.5 line-clamp-2 hidden text-[13px] leading-snug text-fg-subtle sm:block">{{ s.prompt }}</span>
          </span>
        </button>
      </li>
    </ul>
  </div>
</template>
