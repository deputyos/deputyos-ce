<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { PanelLeftOpen, SquarePen } from "@lucide/vue";
import { state, current, newChat } from "../store";

const props = defineProps<{ sidebarOpen: boolean }>();
const emit = defineEmits<{ toggleSidebar: [] }>();
const { t } = useI18n();

const platform = computed(() => state.info?.platform.name ?? "");
const title = computed(() => (current.value ? current.value.title.trim() || t("sidebar.untitled") : ""));
void props;
</script>

<template>
  <header class="flex h-14 shrink-0 items-center gap-1.5 px-2 sm:px-3">
    <template v-if="!sidebarOpen">
      <button
        class="grid h-9 w-9 place-items-center rounded-lg text-fg-muted transition-colors hover:bg-surface-2 hover:text-fg"
        :aria-label="t('sidebar.show')"
        :title="t('sidebar.show')"
        aria-controls="conversations"
        aria-expanded="false"
        data-testid="show-sidebar"
        @click="emit('toggleSidebar')"
      >
        <PanelLeftOpen class="h-[18px] w-[18px] rtl:-scale-x-100" />
      </button>
      <button
        class="grid h-9 w-9 place-items-center rounded-lg text-fg-muted transition-colors hover:bg-surface-2 hover:text-fg"
        :aria-label="t('sidebar.newChat')"
        :title="t('sidebar.newChat')"
        @click="newChat"
      >
        <SquarePen class="h-[17px] w-[17px]" />
      </button>
    </template>
    <div class="flex min-w-0 flex-1 items-center gap-2 px-1.5">
      <h1 class="flex min-w-0 items-center gap-2 text-[17px] font-semibold" data-testid="platform-name">
        <span class="truncate">{{ platform }}</span>
        <span
          v-if="state.info"
          class="h-2 w-2 shrink-0 rounded-full"
          :class="state.info.ready ? 'bg-success shadow-[0_0_0_3px_rgb(var(--dz-success)/0.18)]' : 'bg-warning'"
          aria-hidden="true"
        />
      </h1>
      <template v-if="title">
        <span class="hidden text-fg-subtle/60 sm:inline" aria-hidden="true">/</span>
        <p class="hidden min-w-0 truncate text-[14px] text-fg-muted sm:block" dir="auto" data-testid="conversation-title">{{ title }}</p>
      </template>
    </div>
  </header>
</template>
