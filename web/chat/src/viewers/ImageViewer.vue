<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// Lightbox: fits the screen; zoom with the buttons, a double-click, or
// Ctrl/⌘ + wheel; drag or scroll to pan when zoomed in.
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { Maximize, ZoomIn, ZoomOut } from "@lucide/vue";
import type { Attachment } from "../api";
import ViewerMessage from "./ViewerMessage.vue";

const props = defineProps<{ attachment: Attachment }>();
const { t } = useI18n();
const box = ref<HTMLElement>();
const natural = ref({ w: 0, h: 0 });
const zoom = ref(0); // 0 = fit
const failed = ref(false);

function fitScale() {
  const el = box.value;
  if (!el || !natural.value.w) return 1;
  return Math.min(1, (el.clientWidth - 48) / natural.value.w, (el.clientHeight - 48) / natural.value.h);
}
const scale = computed(() => (zoom.value === 0 ? fitScale() : zoom.value));
const percent = computed(() => Math.round(scale.value * 100));
const style = computed(() =>
  natural.value.w ? { width: `${natural.value.w * scale.value}px`, height: `${natural.value.h * scale.value}px` } : {},
);

function onLoad(event: Event) {
  const img = event.target as HTMLImageElement;
  natural.value = { w: img.naturalWidth, h: img.naturalHeight };
}
function set(next: number) {
  zoom.value = Math.min(8, Math.max(0.05, next));
}
const zoomIn = () => set(scale.value * 1.25);
const zoomOut = () => set(scale.value / 1.25);
const fit = () => (zoom.value = 0);
function toggle() {
  if (zoom.value === 0 && fitScale() < 1) set(1);
  else if (zoom.value === 0) set(2);
  else fit();
}
function onWheel(event: WheelEvent) {
  if (!event.ctrlKey && !event.metaKey) return;
  event.preventDefault();
  set(scale.value * (event.deltaY < 0 ? 1.1 : 1 / 1.1));
}

// Drag to pan.
let drag: { x: number; y: number; left: number; top: number } | null = null;
function onDown(event: PointerEvent) {
  if (zoom.value === 0 || event.pointerType === "touch") return;
  drag = { x: event.clientX, y: event.clientY, left: box.value!.scrollLeft, top: box.value!.scrollTop };
  (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
}
function onMove(event: PointerEvent) {
  if (!drag || !box.value) return;
  box.value.scrollLeft = drag.left - (event.clientX - drag.x);
  box.value.scrollTop = drag.top - (event.clientY - drag.y);
}
const onUp = () => (drag = null);
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <div v-else class="relative h-full">
    <div
      ref="box"
      class="dz-scroll flex h-full overflow-auto bg-[repeating-conic-gradient(rgb(var(--dz-surface-2))_0%_25%,transparent_0%_50%)] bg-[length:20px_20px]"
      :class="zoom === 0 ? 'cursor-zoom-in' : 'cursor-grab active:cursor-grabbing'"
      @wheel="onWheel"
      @pointerdown="onDown"
      @pointermove="onMove"
      @pointerup="onUp"
      @pointercancel="onUp"
      @dblclick="toggle"
    >
      <img
        :src="props.attachment.url"
        :alt="attachment.name"
        :style="style"
        class="m-auto block max-w-none select-none rounded-sm shadow-dz-lg"
        draggable="false"
        data-testid="image-view"
        @load="onLoad"
        @error="failed = true"
      />
    </div>
    <div class="absolute bottom-4 left-1/2 flex -translate-x-1/2 items-center gap-0.5 rounded-full border border-line bg-surface/95 p-1 shadow-dz backdrop-blur">
      <button class="grid h-8 w-8 place-items-center rounded-full text-fg-muted hover:bg-surface-2 hover:text-fg" :aria-label="t('viewer.zoomOut')" :title="t('viewer.zoomOut')" @click="zoomOut">
        <ZoomOut class="h-4 w-4" />
      </button>
      <span class="w-12 text-center font-mono text-[12px] tabular-nums text-fg-muted" aria-live="polite">{{ percent }}%</span>
      <button class="grid h-8 w-8 place-items-center rounded-full text-fg-muted hover:bg-surface-2 hover:text-fg" :aria-label="t('viewer.zoomIn')" :title="t('viewer.zoomIn')" data-testid="zoom-in" @click="zoomIn">
        <ZoomIn class="h-4 w-4" />
      </button>
      <span class="mx-0.5 h-5 w-px bg-line" />
      <button class="grid h-8 w-8 place-items-center rounded-full text-fg-muted hover:bg-surface-2 hover:text-fg" :aria-label="t('viewer.fit')" :title="t('viewer.fit')" @click="fit">
        <Maximize class="h-4 w-4" />
      </button>
    </div>
  </div>
</template>
