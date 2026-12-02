<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// PDF pages drawn by pdf.js (legacy build for older webviews), its worker
// bundled with the app. One page at a time, fitted to the width.
import { computed, onMounted, onUnmounted, ref, shallowRef, watch } from "vue";
import { useI18n } from "vue-i18n";
import { ChevronLeft, ChevronRight, ZoomIn, ZoomOut } from "@lucide/vue";
import DzSpinner from "@deputyos-ce/ui/src/components/DzSpinner.vue";
import * as pdfjs from "pdfjs-dist/legacy/build/pdf.mjs";
import PdfWorker from "pdfjs-dist/legacy/build/pdf.worker.min.mjs?worker";
import type { PDFDocumentLoadingTask, PDFDocumentProxy, RenderTask } from "pdfjs-dist/legacy/build/pdf.mjs";
import type { Attachment } from "../api";
import ViewerMessage from "./ViewerMessage.vue";

// One worker for the page's lifetime, built as an ordinary .js asset.
pdfjs.GlobalWorkerOptions.workerPort ??= new PdfWorker();

const props = defineProps<{ attachment: Attachment }>();
const { t } = useI18n();
const box = ref<HTMLElement>();
const canvas = ref<HTMLCanvasElement>();
const doc = shallowRef<PDFDocumentProxy | null>(null);
const page = ref(1);
const zoom = ref(1);
const failed = ref(false);
const pageInput = ref("1");
let task: RenderTask | null = null;
let loading: PDFDocumentLoadingTask | null = null;

const total = computed(() => doc.value?.numPages ?? 0);

async function draw() {
  if (!doc.value || !canvas.value || !box.value) return;
  task?.cancel();
  const p = await doc.value.getPage(page.value);
  const base = p.getViewport({ scale: 1 });
  const width = Math.min(box.value.clientWidth - 32, 1100);
  const scale = (width / base.width) * zoom.value;
  const viewport = p.getViewport({ scale });
  const ratio = window.devicePixelRatio || 1;
  const el = canvas.value;
  el.width = Math.floor(viewport.width * ratio);
  el.height = Math.floor(viewport.height * ratio);
  el.style.width = `${Math.floor(viewport.width)}px`;
  el.style.height = `${Math.floor(viewport.height)}px`;
  task = p.render({ canvas: el, viewport, transform: ratio !== 1 ? [ratio, 0, 0, ratio, 0, 0] : undefined });
  try {
    await task.promise;
  } catch {
    /* cancelled by a newer draw */
  }
}

onMounted(async () => {
  try {
    loading = pdfjs.getDocument({ url: props.attachment.url, enableXfa: false });
    doc.value = await loading.promise;
    await draw();
  } catch {
    failed.value = true;
  }
});
onUnmounted(() => {
  task?.cancel();
  void loading?.destroy();
});
watch([page, zoom], () => {
  pageInput.value = String(page.value);
  void draw();
  box.value?.scrollTo({ top: 0 });
});

const go = (n: number) => (page.value = Math.min(total.value, Math.max(1, n)));
function onPageInput() {
  const n = Number.parseInt(pageInput.value, 10);
  if (Number.isFinite(n)) go(n);
  else pageInput.value = String(page.value);
}
function onKey(event: KeyboardEvent) {
  if ((event.target as Element).tagName === "INPUT") return;
  if (event.key === "ArrowRight" || event.key === "PageDown") go(page.value + 1);
  if (event.key === "ArrowLeft" || event.key === "PageUp") go(page.value - 1);
}
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <div v-else class="relative h-full" @keydown="onKey">
    <div ref="box" class="dz-scroll flex h-full justify-center overflow-auto p-4 pb-20" tabindex="0" :aria-label="attachment.name">
      <DzSpinner v-if="!doc" class="m-auto h-6 w-6 text-fg-subtle" />
      <canvas ref="canvas" class="h-fit rounded-sm bg-white shadow-dz-lg" :class="!doc && 'hidden'" data-testid="pdf-canvas" />
    </div>
    <div
      v-if="doc"
      class="absolute bottom-4 left-1/2 flex -translate-x-1/2 items-center gap-0.5 rounded-full border border-line bg-surface/95 p-1 shadow-dz backdrop-blur"
      dir="ltr"
    >
      <button class="grid h-8 w-8 place-items-center rounded-full text-fg-muted hover:bg-surface-2 hover:text-fg disabled:opacity-35" :disabled="page <= 1" :aria-label="t('viewer.previous')" :title="t('viewer.previous')" @click="go(page - 1)">
        <ChevronLeft class="h-4 w-4" />
      </button>
      <label class="flex items-center gap-1.5 px-1 text-[12.5px] text-fg-muted">
        <span class="sr-only">{{ t("viewer.page", { page, total }) }}</span>
        <input
          v-model="pageInput"
          inputmode="numeric"
          class="h-7 w-10 rounded-md border border-line bg-surface text-center font-mono text-[12.5px] text-fg outline-none focus:border-accent"
          data-testid="pdf-page"
          @change="onPageInput"
          @keydown.enter="onPageInput"
        />
        <span class="tabular-nums" data-testid="pdf-total">/ {{ total }}</span>
      </label>
      <button class="grid h-8 w-8 place-items-center rounded-full text-fg-muted hover:bg-surface-2 hover:text-fg disabled:opacity-35" :disabled="page >= total" :aria-label="t('viewer.next')" :title="t('viewer.next')" data-testid="pdf-next" @click="go(page + 1)">
        <ChevronRight class="h-4 w-4" />
      </button>
      <span class="mx-0.5 h-5 w-px bg-line" />
      <button class="grid h-8 w-8 place-items-center rounded-full text-fg-muted hover:bg-surface-2 hover:text-fg" :aria-label="t('viewer.zoomOut')" :title="t('viewer.zoomOut')" @click="zoom = Math.max(0.5, zoom / 1.2)">
        <ZoomOut class="h-4 w-4" />
      </button>
      <button class="grid h-8 w-8 place-items-center rounded-full text-fg-muted hover:bg-surface-2 hover:text-fg" :aria-label="t('viewer.zoomIn')" :title="t('viewer.zoomIn')" @click="zoom = Math.min(4, zoom * 1.2)">
        <ZoomIn class="h-4 w-4" />
      </button>
    </div>
  </div>
</template>
