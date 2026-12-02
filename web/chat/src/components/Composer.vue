<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { ArrowUp, Paperclip, Square, X } from "@lucide/vue";
import { toast } from "@deputyos-ce/ui/src/toast";
import { acceptMode, addFiles, canSend, removeFile, send, state, stop, uploading } from "../store";
import { formatSize } from "../lib/format";
import FileIcon from "./FileIcon.vue";

const { t } = useI18n();
const textarea = ref<HTMLTextAreaElement>();
const picker = ref<HTMLInputElement>();

const name = computed(() => state.info?.platform.name ?? "");
const streaming = computed(() => !!state.streamingId && state.streamingId === state.currentId);
const busyElsewhere = computed(() => !!state.streamingId && state.streamingId !== state.currentId);
const attachLabel = computed(() =>
  acceptMode.value === "none" ? t("composer.noAttachments") : acceptMode.value === "images" ? t("composer.attachImages") : t("composer.attach"),
);
const accept = computed(() => (acceptMode.value === "images" ? "image/*" : undefined));
// Phones: Enter makes a new line (there is no Shift key); the button sends.
const touch = window.matchMedia("(hover: none) and (pointer: coarse)").matches;

function resize() {
  const el = textarea.value;
  if (!el) return;
  el.style.height = "auto";
  el.style.height = `${Math.min(el.scrollHeight, Math.round(window.innerHeight * 0.4))}px`;
}
watch(
  () => state.draft,
  () => nextTick(resize),
);
watch(
  () => state.focusComposer,
  async () => {
    await nextTick();
    const el = textarea.value;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  },
);

function submit() {
  if (!canSend.value) return;
  void send();
}

function onKeydown(event: KeyboardEvent) {
  if (event.key !== "Enter" || event.shiftKey || event.altKey || event.isComposing || event.keyCode === 229) return;
  if (touch) return;
  event.preventDefault();
  submit();
}

function onPaste(event: ClipboardEvent) {
  const files = Array.from(event.clipboardData?.files ?? []);
  if (!files.length) return;
  if (!event.clipboardData?.getData("text/plain")) event.preventDefault();
  addFiles(files);
}

function openPicker() {
  if (acceptMode.value === "none") return void toast(t("composer.noAttachments"), "info");
  picker.value?.click();
}
function onPicked() {
  const files = Array.from(picker.value?.files ?? []);
  if (picker.value) picker.value.value = "";
  addFiles(files);
}

// Drop files anywhere on the page.
const dragging = ref(false);
let depth = 0;
const hasFiles = (event: DragEvent) => Array.from(event.dataTransfer?.types ?? []).includes("Files");
function onDragEnter(event: DragEvent) {
  if (!hasFiles(event) || !state.info?.ready) return;
  event.preventDefault();
  depth += 1;
  dragging.value = true;
}
function onDragOver(event: DragEvent) {
  if (!hasFiles(event)) return;
  event.preventDefault();
  if (event.dataTransfer) event.dataTransfer.dropEffect = acceptMode.value === "none" ? "none" : "copy";
}
function onDragLeave(event: DragEvent) {
  if (!hasFiles(event)) return;
  depth = Math.max(0, depth - 1);
  if (!depth) dragging.value = false;
}
function onDrop(event: DragEvent) {
  if (!hasFiles(event)) return;
  event.preventDefault();
  depth = 0;
  dragging.value = false;
  addFiles(Array.from(event.dataTransfer?.files ?? []));
}
onMounted(() => {
  window.addEventListener("dragenter", onDragEnter);
  window.addEventListener("dragover", onDragOver);
  window.addEventListener("dragleave", onDragLeave);
  window.addEventListener("drop", onDrop);
  resize();
  if (!touch) textarea.value?.focus();
});
onUnmounted(() => {
  window.removeEventListener("dragenter", onDragEnter);
  window.removeEventListener("dragover", onDragOver);
  window.removeEventListener("dragleave", onDragLeave);
  window.removeEventListener("drop", onDrop);
});
</script>

<template>
  <div class="relative shrink-0 px-3 pb-[max(env(safe-area-inset-bottom),0.75rem)] sm:px-6">
    <!-- Text scrolling under the composer fades out instead of being cut. -->
    <div class="pointer-events-none absolute inset-x-0 -top-6 h-6 bg-gradient-to-b from-surface/0 to-surface" aria-hidden="true" />
    <form
      class="mx-auto w-full max-w-[46rem] rounded-[1.6rem] border border-line bg-surface shadow-dz transition-[border-color,box-shadow] focus-within:border-line-strong focus-within:shadow-[0_0_0_4px_rgb(var(--dz-signal)/0.09),var(--dz-shadow)]"
      data-testid="composer"
      @submit.prevent="submit"
    >
      <!-- Files being attached -->
      <ul v-if="state.files.length" class="flex flex-wrap gap-2 px-3 pt-3" data-testid="chips">
        <li
          v-for="file in state.files"
          :key="file.key"
          class="group relative"
          :data-status="file.status"
          data-testid="chip"
        >
          <div
            v-if="file.preview"
            class="relative h-16 w-16 overflow-hidden rounded-xl border bg-surface-2"
            :class="file.status === 'error' ? 'border-danger' : 'border-line'"
            :title="file.error || file.file.name"
          >
            <img :src="file.preview" :alt="file.file.name" class="h-full w-full object-cover" />
            <div v-if="file.status === 'uploading'" class="absolute inset-0 grid place-items-center bg-overlay/45">
              <svg viewBox="0 0 36 36" class="h-8 w-8 -rotate-90" role="progressbar" :aria-valuenow="Math.round(file.progress * 100)" aria-valuemin="0" aria-valuemax="100" :aria-label="t('composer.uploading', { percent: Math.round(file.progress * 100) })">
                <circle cx="18" cy="18" r="15" fill="none" stroke="white" stroke-opacity="0.3" stroke-width="3.5" />
                <circle cx="18" cy="18" r="15" fill="none" stroke="white" stroke-width="3.5" stroke-linecap="round" :stroke-dasharray="94.25" :stroke-dashoffset="94.25 * (1 - Math.max(0.04, file.progress))" class="transition-[stroke-dashoffset]" />
              </svg>
            </div>
          </div>
          <div
            v-else
            class="relative flex h-16 w-[13.5rem] max-w-[calc(100vw-5rem)] items-center gap-2.5 overflow-hidden rounded-xl border bg-surface-2/60 pe-8 ps-2.5"
            :class="file.status === 'error' ? 'border-danger/60' : 'border-line'"
          >
            <FileIcon :name="file.file.name" :mime="file.file.type" class="h-9 w-9" />
            <div class="min-w-0">
              <p class="truncate text-[13px] font-medium text-fg">{{ file.file.name }}</p>
              <p v-if="file.status === 'error'" class="truncate text-[12px] text-danger" :title="file.error">{{ file.error }}</p>
              <p v-else-if="file.status === 'uploading'" class="text-[12px] text-fg-subtle">{{ t("composer.uploading", { percent: Math.round(file.progress * 100) }) }}</p>
              <p v-else class="text-[12px] text-fg-subtle">{{ formatSize(file.file.size) }}</p>
            </div>
            <div v-if="file.status === 'uploading'" class="absolute inset-x-0 bottom-0 h-[3px] bg-line">
              <div class="h-full bg-signal transition-[width]" :style="{ width: `${Math.max(4, file.progress * 100)}%` }" />
            </div>
          </div>
          <button
            type="button"
            class="absolute -end-1.5 -top-1.5 grid h-6 w-6 place-items-center rounded-full border border-line bg-surface text-fg-muted shadow-sm transition hover:text-fg"
            :aria-label="t('composer.remove', { name: file.file.name })"
            data-testid="remove-chip"
            @click="removeFile(file.key)"
          >
            <X class="h-3.5 w-3.5" />
          </button>
        </li>
      </ul>

      <label for="composer-input" class="sr-only">{{ t("composer.label") }}</label>
      <textarea
        id="composer-input"
        ref="textarea"
        v-model="state.draft"
        rows="1"
        class="dz-scroll block max-h-[40vh] w-full resize-none bg-transparent px-[1.15rem] pb-1 pt-3.5 text-[15px] leading-[1.6] text-fg outline-none placeholder:text-fg-subtle"
        :placeholder="t('composer.placeholder', { name })"
        :enterkeyhint="touch ? 'enter' : 'send'"
        data-testid="composer-input"
        @keydown="onKeydown"
        @paste="onPaste"
        @input="resize"
      />

      <div class="flex items-center gap-2 px-2.5 pb-2.5 pt-1">
        <button
          type="button"
          class="grid h-9 w-9 place-items-center rounded-full text-fg-muted transition-colors hover:bg-surface-2 hover:text-fg aria-disabled:cursor-not-allowed aria-disabled:opacity-40 aria-disabled:hover:bg-transparent"
          :aria-label="attachLabel"
          :title="attachLabel"
          :aria-disabled="acceptMode === 'none' || undefined"
          data-testid="attach"
          @click="openPicker"
        >
          <Paperclip class="h-[18px] w-[18px]" />
        </button>
        <input ref="picker" type="file" class="hidden" multiple :accept="accept" data-testid="file-input" tabindex="-1" @change="onPicked" />
        <p class="min-w-0 flex-1 truncate text-[12px] text-fg-subtle" aria-live="polite">
          <span v-if="uploading">{{ t("composer.waitUploads") }}</span>
          <span v-else-if="!touch" class="hidden sm:inline">{{ t("composer.hint") }}</span>
        </p>
        <button
          v-if="streaming"
          type="button"
          class="grid h-9 w-9 place-items-center rounded-full bg-fg text-surface shadow-sm transition-transform hover:scale-105 active:scale-95"
          :aria-label="t('composer.stop')"
          :title="t('composer.stop')"
          data-testid="stop"
          @click="stop"
        >
          <Square class="h-3.5 w-3.5" fill="currentColor" />
        </button>
        <button
          v-else
          type="submit"
          class="grid h-9 w-9 place-items-center rounded-full bg-accent text-accent-fg shadow-sm transition-[background-color,transform,opacity] hover:bg-accent-hover active:scale-95 disabled:bg-surface-3 disabled:text-fg-subtle disabled:shadow-none"
          :disabled="!canSend || busyElsewhere"
          :aria-label="uploading ? t('composer.waitUploads') : t('composer.send')"
          :title="uploading ? t('composer.waitUploads') : t('composer.send')"
          data-testid="send"
        >
          <ArrowUp class="h-[18px] w-[18px]" stroke-width="2.4" />
        </button>
      </div>
    </form>
  </div>

  <Transition enter-from-class="opacity-0" leave-to-class="opacity-0" enter-active-class="transition duration-150" leave-active-class="transition duration-150">
    <div v-if="dragging" class="pointer-events-none fixed inset-0 z-50 grid place-items-center bg-overlay/30 p-6 backdrop-blur-[2px]" data-testid="drop-overlay">
      <div class="flex flex-col items-center gap-3 rounded-3xl border-2 border-dashed border-signal bg-surface px-10 py-8 text-center shadow-dz-lg">
        <span class="grid h-12 w-12 place-items-center rounded-2xl bg-accent-soft text-accent"><Paperclip class="h-6 w-6" /></span>
        <p class="dz-display text-lg font-semibold">{{ acceptMode === "none" ? t("composer.noAttachments") : t("composer.drop") }}</p>
      </div>
    </div>
  </Transition>
</template>
