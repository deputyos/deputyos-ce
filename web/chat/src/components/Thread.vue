<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { ArrowDown } from "@lucide/vue";
import { state } from "../store";
import MessageItem from "./MessageItem.vue";
import EmptyThread from "./EmptyThread.vue";

const { t } = useI18n();
const scroller = ref<HTMLElement>();
const content = ref<HTMLElement>();
/** Follow new text unless the reader scrolled up. */
const stick = ref(true);

function atBottom() {
  const el = scroller.value!;
  return el.scrollHeight - el.scrollTop - el.clientHeight < 72;
}
function onScroll() {
  stick.value = atBottom();
}
// Stop following the moment the reader moves up, before the scroll event
// arrives, so new text can't pull the view back down under them.
function release() {
  if (!atBottom() || state.streamingId) stick.value = false;
}
function onWheel(event: WheelEvent) {
  if (event.deltaY < 0) stick.value = false;
}
let touchY = 0;
function onTouchStart(event: TouchEvent) {
  touchY = event.touches[0]?.clientY ?? 0;
}
function onTouchMove(event: TouchEvent) {
  if ((event.touches[0]?.clientY ?? 0) > touchY + 4) stick.value = false;
}
function onKey(event: KeyboardEvent) {
  if (["PageUp", "ArrowUp", "Home"].includes(event.key)) stick.value = false;
}
function onPointerDown(event: PointerEvent) {
  // A press on the scrollbar itself.
  if (event.target === scroller.value) release();
}
function toBottom(smooth = false) {
  const el = scroller.value;
  if (!el) return;
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  el.scrollTo({ top: el.scrollHeight, behavior: smooth && !reduce ? "smooth" : "auto" });
  stick.value = true;
}

let observer: ResizeObserver | null = null;
onMounted(() => {
  observer = new ResizeObserver(() => {
    if (stick.value && state.messages.length) toBottom();
  });
  if (content.value) observer.observe(content.value);
  if (scroller.value) observer.observe(scroller.value);
});
onUnmounted(() => observer?.disconnect());

// A new conversation, or a message we just sent, always scrolls down.
watch(
  () => state.currentId,
  () => nextTick(() => toBottom()),
);
watch(
  () => state.messages.length,
  (now, before) => {
    if (now > before && state.streamingId) nextTick(() => toBottom());
  },
);
</script>

<template>
  <div class="relative flex flex-col">
    <div
      ref="scroller"
      class="dz-scroll min-h-0 flex-1 overflow-y-auto overscroll-contain"
      @scroll.passive="onScroll"
      @wheel.passive="onWheel"
      @touchstart.passive="onTouchStart"
      @touchmove.passive="onTouchMove"
      @keydown="onKey"
      @pointerdown="onPointerDown"
    >
      <div ref="content" class="mx-auto flex min-h-full w-full max-w-[46rem] flex-col px-4 pb-8 pt-2 sm:px-6">
        <EmptyThread v-if="!state.currentId && !state.messages.length" />
        <div v-else-if="state.messagesLoading && !state.messages.length" class="space-y-6 pt-6" aria-hidden="true">
          <div class="ms-auto h-11 w-2/5 animate-dz-pulse rounded-2xl bg-surface-2" />
          <div class="space-y-2.5">
            <div class="h-3.5 w-11/12 animate-dz-pulse rounded bg-surface-2" />
            <div class="h-3.5 w-4/5 animate-dz-pulse rounded bg-surface-2" />
            <div class="h-3.5 w-3/5 animate-dz-pulse rounded bg-surface-2" />
          </div>
        </div>
        <ol v-else role="log" aria-live="polite" aria-relevant="additions text" class="flex flex-col gap-5 pt-4" data-testid="messages">
          <MessageItem v-for="(message, i) in state.messages" :key="message.id" :message="message" :last="i === state.messages.length - 1" />
        </ol>
      </div>
    </div>
    <Transition
      enter-from-class="opacity-0 translate-y-2"
      leave-to-class="opacity-0 translate-y-2"
      enter-active-class="transition duration-150"
      leave-active-class="transition duration-150"
    >
      <button
        v-if="!stick && state.messages.length"
        class="absolute bottom-3 left-1/2 inline-flex h-9 -translate-x-1/2 items-center gap-1.5 rounded-full border border-line bg-surface/95 pe-4 ps-3 text-[13px] font-medium text-fg shadow-dz backdrop-blur hover:border-line-strong"
        data-testid="jump"
        @click="toBottom(true)"
      >
        <ArrowDown class="h-4 w-4" />
        {{ t("message.jump") }}
      </button>
    </Transition>
  </div>
</template>
