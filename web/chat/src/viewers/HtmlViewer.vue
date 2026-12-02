<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// HTML files render in a fully sandboxed frame (sandbox=""): no scripts, no
// forms, no same-origin access, so the page can't reach the chat or the agent.
import { onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { ShieldCheck } from "@lucide/vue";
import type { Attachment } from "../api";
import { fetchText } from "./fetch";
import ViewerLoading from "./ViewerLoading.vue";
import ViewerMessage from "./ViewerMessage.vue";

const props = defineProps<{ attachment: Attachment }>();
const { t } = useI18n();
const html = ref<string | null>(null);
const failed = ref(false);

onMounted(async () => {
  try {
    html.value = (await fetchText(props.attachment.url, 5_000_000)).text;
  } catch {
    failed.value = true;
  }
});
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <ViewerLoading v-else-if="html === null" />
  <div v-else class="flex h-full flex-col">
    <p class="flex shrink-0 items-center gap-2 border-b border-line bg-surface px-4 py-2 text-[12.5px] text-fg-muted">
      <ShieldCheck class="h-4 w-4 shrink-0 text-success" />
      {{ t("viewer.sandboxed") }}
    </p>
    <iframe :srcdoc="html" sandbox="" referrerpolicy="no-referrer" class="min-h-0 w-full flex-1 bg-white" :title="attachment.name" data-testid="html-frame" />
  </div>
</template>
