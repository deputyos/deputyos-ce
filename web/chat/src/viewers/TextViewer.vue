<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// Plain text and source code (highlighted), and Markdown files (rendered).
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import type { Attachment } from "../api";
import { CODE_EXTENSIONS, extension, type FileKind } from "../lib/files";
import { highlightCode, loadHighlighter, renderVersion } from "../lib/markdown";
import Markdown from "../components/Markdown.vue";
import { fetchText } from "./fetch";
import ViewerLoading from "./ViewerLoading.vue";
import ViewerMessage from "./ViewerMessage.vue";

const props = defineProps<{ attachment: Attachment; kind: FileKind }>();
const { t } = useI18n();
const text = ref<string | null>(null);
const truncated = ref(false);
const failed = ref(false);

const language = computed(() => {
  const ext = extension(props.attachment.name);
  if (ext === "json" || props.attachment.mime.includes("json")) return "json";
  return CODE_EXTENSIONS[ext] ?? "";
});

onMounted(async () => {
  try {
    if (props.kind === "code") void loadHighlighter();
    const result = await fetchText(props.attachment.url);
    text.value = result.text;
    truncated.value = result.truncated;
  } catch {
    failed.value = true;
  }
});

const lines = computed(() => (text.value ?? "").split("\n").length);
const highlighted = computed(() => {
  void renderVersion.value;
  if (props.kind !== "code" || text.value === null || text.value.length > 300_000) return null;
  return highlightCode(text.value, language.value || "plaintext");
});
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <ViewerLoading v-else-if="text === null" />
  <div v-else class="flex h-full flex-col">
    <p v-if="truncated" class="shrink-0 border-b border-line bg-warning-soft/60 px-4 py-2 text-[12.5px] text-warning">{{ t("viewer.truncated") }}</p>
    <div v-if="kind === 'markdown'" class="dz-scroll min-h-0 flex-1 overflow-auto bg-surface" data-testid="markdown-view">
      <div class="mx-auto max-w-[46rem] px-5 py-8 sm:px-8"><Markdown :source="text" /></div>
    </div>
    <div v-else class="dz-scroll flex min-h-0 flex-1 overflow-auto bg-[rgb(var(--chat-code-bg))]" dir="ltr" data-testid="text-view">
      <pre
        class="select-none border-e border-line/70 px-3 py-4 text-end font-mono text-[12.5px] leading-[1.65] text-fg-subtle/70"
        aria-hidden="true"
      >{{ Array.from({ length: Math.min(lines, 20000) }, (_, i) => i + 1).join("\n") }}</pre>
      <!-- eslint-disable-next-line vue/no-v-html -- highlight.js output is escaped -->
      <pre v-if="highlighted !== null" class="flex-1 px-4 py-4 font-mono text-[12.5px] leading-[1.65] text-fg"><code class="hljs" v-html="highlighted" /></pre>
      <pre v-else class="flex-1 whitespace-pre px-4 py-4 font-mono text-[12.5px] leading-[1.65] text-fg">{{ text }}</pre>
    </div>
  </div>
</template>
