<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// A file opened from a message: the right viewer for its type, always with a
// download button. Each viewer is its own chunk, loaded when first opened.
import { computed, defineAsyncComponent, onMounted, ref, type Component } from "vue";
import { useI18n } from "vue-i18n";
import { Download, X } from "@lucide/vue";
import type { Attachment } from "../api";
import { fileKind, typeLabel, type FileKind } from "../lib/files";
import { formatSize } from "../lib/format";
import FileIcon from "./FileIcon.vue";
import ViewerMessage from "../viewers/ViewerMessage.vue";
import ViewerLoading from "../viewers/ViewerLoading.vue";

const props = defineProps<{ attachment: Attachment }>();
const emit = defineEmits<{ close: [] }>();
const { t } = useI18n();

const lazy = (load: () => Promise<Component | { default: Component }>) =>
  defineAsyncComponent({ loader: load, loadingComponent: ViewerLoading, delay: 120, errorComponent: ViewerMessage });

const viewers: Record<FileKind, Component> = {
  image: lazy(() => import("../viewers/ImageViewer.vue")),
  pdf: lazy(() => import("../viewers/PdfViewer.vue")),
  csv: lazy(() => import("../viewers/CsvViewer.vue")),
  sheet: lazy(() => import("../viewers/SheetViewer.vue")),
  json: lazy(() => import("../viewers/JsonViewer.vue")),
  audio: lazy(() => import("../viewers/MediaViewer.vue")),
  video: lazy(() => import("../viewers/MediaViewer.vue")),
  markdown: lazy(() => import("../viewers/TextViewer.vue")),
  html: lazy(() => import("../viewers/HtmlViewer.vue")),
  code: lazy(() => import("../viewers/TextViewer.vue")),
  text: lazy(() => import("../viewers/TextViewer.vue")),
  other: ViewerMessage,
};

const kind = computed(() => fileKind(props.attachment.name, props.attachment.mime));
const viewer = computed(() => viewers[kind.value]);
const dialog = ref<HTMLDialogElement>();
onMounted(() => dialog.value?.showModal());
</script>

<template>
  <dialog
    ref="dialog"
    class="dz-viewer m-0 h-full max-h-none w-full max-w-none overflow-hidden bg-surface p-0 text-fg backdrop:bg-overlay/60 backdrop:backdrop-blur-sm sm:m-auto sm:h-[min(56rem,92dvh)] sm:w-[min(76rem,94vw)] sm:rounded-2xl sm:border sm:border-line sm:shadow-dz-lg open:animate-dz-in"
    :aria-label="attachment.name"
    data-testid="viewer"
    :data-kind="kind"
    @close="emit('close')"
    @click.self="emit('close')"
  >
    <div class="flex h-full flex-col">
      <header class="flex shrink-0 items-center gap-3 border-b border-line py-2.5 pe-2.5 ps-4 pt-[max(env(safe-area-inset-top),0.625rem)]">
        <FileIcon :name="attachment.name" :mime="attachment.mime" class="h-9 w-9" />
        <div class="min-w-0 flex-1">
          <h2 class="truncate text-[14.5px] font-semibold" data-testid="viewer-name">{{ attachment.name }}</h2>
          <p class="truncate text-[12px] text-fg-subtle">{{ typeLabel(attachment.name, attachment.mime) }} · {{ formatSize(attachment.size) }}</p>
        </div>
        <a
          :href="attachment.url"
          :download="attachment.name"
          class="inline-flex h-9 items-center gap-2 rounded-lg border border-line bg-surface px-3 text-[13px] font-medium shadow-sm transition-colors hover:border-line-strong hover:bg-surface-2"
          data-testid="viewer-download"
        >
          <Download class="h-4 w-4" />
          <span class="hidden sm:inline">{{ t("message.download") }}</span>
          <span class="sr-only sm:hidden">{{ t("message.download") }}</span>
        </a>
        <button
          class="grid h-9 w-9 place-items-center rounded-lg text-fg-muted transition-colors hover:bg-surface-2 hover:text-fg"
          :aria-label="t('viewer.close')"
          :title="t('viewer.close')"
          data-testid="viewer-close"
          autofocus
          @click="emit('close')"
        >
          <X class="h-5 w-5" />
        </button>
      </header>
      <div class="relative min-h-0 flex-1 bg-bg">
        <component :is="viewer" :attachment="attachment" :kind="kind" />
      </div>
    </div>
  </dialog>
</template>
