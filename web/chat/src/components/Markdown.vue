<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { toast } from "@deputyos-ce/ui/src/toast";
import { markdown } from "../lib/renderer";
import { copyText, downloadBlob } from "../lib/clipboard";
import { isDark } from "../theme";

const props = defineProps<{ source: string; streaming?: boolean }>();
const { t, locale } = useI18n();

const html = computed(() => {
  const m = markdown.value;
  if (!m) return null;
  void m.renderVersion.value;
  void locale.value;
  return m.renderMarkdown(props.source, {
    streaming: !!props.streaming,
    dark: isDark.value,
    labels: { copy: t("message.copy"), download: t("message.download"), code: t("message.code") },
  });
});

const EXTENSIONS: Record<string, string> = {
  python: "py", py: "py", javascript: "js", js: "js", typescript: "ts", ts: "ts", bash: "sh", sh: "sh", shell: "sh",
  rust: "rs", go: "go", java: "java", kotlin: "kt", swift: "swift", c: "c", cpp: "cpp", csharp: "cs", ruby: "rb",
  php: "php", sql: "sql", json: "json", yaml: "yaml", yml: "yaml", html: "html", xml: "xml", css: "css", scss: "scss",
  markdown: "md", md: "md", toml: "toml", ini: "ini", dockerfile: "Dockerfile", mermaid: "mmd", diff: "diff", lua: "lua", r: "r",
};

async function onClick(event: MouseEvent) {
  const button = (event.target as Element).closest<HTMLButtonElement>("button[data-action]");
  if (!button) return;
  const block = button.closest<HTMLElement>(".dz-code");
  const code = block?.querySelector("code")?.textContent ?? "";
  const language = block?.dataset.lang ?? "";
  if (button.dataset.action === "copy") {
    if (!(await copyText(code))) return void toast(t("toast.copyFailed"), "error");
    const label = button.querySelector("span");
    if (label) {
      label.textContent = t("message.copied");
      setTimeout(() => (label.textContent = t("message.copy")), 1600);
    }
  } else if (button.dataset.action === "download") {
    const ext = EXTENSIONS[language] ?? "txt";
    downloadBlob(ext === "Dockerfile" ? ext : `snippet.${ext}`, code);
  }
}
</script>

<template>
  <!-- eslint-disable-next-line vue/no-v-html -- sanitised by DOMPurify in renderMarkdown -->
  <div v-if="html !== null" class="dz-md" dir="auto" :class="streaming && 'dz-streaming'" @click="onClick" v-html="html" />
  <div v-else class="dz-md" dir="auto"><p class="whitespace-pre-wrap">{{ source }}</p></div>
</template>
