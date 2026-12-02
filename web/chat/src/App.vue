<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed, defineAsyncComponent, onMounted, onUnmounted, ref, watch, watchEffect } from "vue";
import { useI18n } from "vue-i18n";
import DzToaster from "@deputyos-ce/ui/src/components/DzToaster.vue";
import { current, state } from "./store";
import Sidebar from "./components/Sidebar.vue";
import ChatHeader from "./components/ChatHeader.vue";
import Thread from "./components/Thread.vue";
import Composer from "./components/Composer.vue";
import SetupState from "./components/SetupState.vue";

const Viewer = defineAsyncComponent(() => import("./components/Viewer.vue"));

// Wide screens: the list sits beside the thread and can be collapsed (the
// choice is remembered). Narrow screens: it slides over the thread.
const wide = window.matchMedia("(min-width: 900px)");
const isWide = ref(wide.matches);
const KEY = "deputyos-chat-sidebar";
function remembered(): boolean {
  try {
    return localStorage.getItem(KEY) !== "closed";
  } catch {
    return true;
  }
}
const sidebarOpen = ref(isWide.value && remembered());

function onWide(event: MediaQueryListEvent) {
  isWide.value = event.matches;
  sidebarOpen.value = event.matches && remembered();
}
onMounted(() => wide.addEventListener("change", onWide));
onUnmounted(() => wide.removeEventListener("change", onWide));

function toggleSidebar() {
  sidebarOpen.value = !sidebarOpen.value;
  if (isWide.value) {
    try {
      localStorage.setItem(KEY, sidebarOpen.value ? "open" : "closed");
    } catch {
      /* storage unavailable */
    }
  }
}

// On a phone, picking a conversation closes the drawer.
watch(
  () => state.currentId,
  () => {
    if (!isWide.value) sidebarOpen.value = false;
  },
);
watch(
  () => state.focusComposer,
  () => {
    if (!isWide.value) sidebarOpen.value = false;
  },
);

// The tab shows the conversation and the agent.
const { t } = useI18n();
watchEffect(() => {
  const platform = state.info?.platform.name ?? "Chat";
  const title = current.value ? current.value.title.trim() || t("sidebar.untitled") : "";
  document.title = title ? `${title} · ${platform}` : platform;
});

const ready = computed(() => state.infoState === "ok" && state.info?.ready);
</script>

<template>
  <div class="flex h-full overflow-hidden bg-bg">
    <Sidebar :open="sidebarOpen" :overlay="!isWide" @close="toggleSidebar" />
    <main class="relative flex min-w-0 flex-1 flex-col bg-surface" :class="isWide && sidebarOpen && 'my-2 me-2 rounded-2xl border border-line shadow-[0_1px_3px_rgb(var(--dz-ink)/0.04)]'">
      <ChatHeader :sidebar-open="sidebarOpen" @toggle-sidebar="toggleSidebar" />
      <SetupState v-if="!ready" />
      <template v-else>
        <Thread class="min-h-0 flex-1" />
        <Composer />
      </template>
    </main>
    <Viewer v-if="state.viewing" :attachment="state.viewing" @close="state.viewing = null" />
    <DzToaster />
  </div>
</template>
