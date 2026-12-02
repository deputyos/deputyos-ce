<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { Check, Copy, RotateCcw, TriangleAlert } from "@lucide/vue";
import { toast } from "@deputyos-ce/ui/src/toast";
import { retry, state, type UiMessage } from "../store";
import { copyText } from "../lib/clipboard";
import { formatFull, formatTime } from "../lib/format";
import Markdown from "./Markdown.vue";
import AttachmentList from "./AttachmentList.vue";

const props = defineProps<{ message: UiMessage; last?: boolean }>();
const { t } = useI18n();

const copied = ref(false);
async function copy() {
  if (!(await copyText(props.message.text))) return void toast(t("toast.copyFailed"), "error");
  copied.value = true;
  setTimeout(() => (copied.value = false), 1600);
}
const time = computed(() => formatTime(props.message.at));
const full = computed(() => formatFull(props.message.at));
const name = computed(() => state.info?.platform.name ?? "");
</script>

<template>
  <!-- You -->
  <li v-if="message.role === 'user'" class="group flex flex-col items-end gap-1.5" data-role="user" :aria-label="t('message.you')">
    <AttachmentList v-if="message.attachments.length" :attachments="message.attachments" end class="max-w-[88%]" />
    <div
      v-if="message.text"
      dir="auto"
      class="max-w-[88%] whitespace-pre-wrap break-words rounded-[1.35rem] rounded-ee-md bg-surface-2 px-4 py-2.5 text-[15px] leading-[1.6] text-fg sm:max-w-[80%]"
      :class="message.local && 'opacity-80'"
    >{{ message.text }}</div>
    <div class="-mt-0.5 flex h-6 items-center gap-1 opacity-0 transition-opacity focus-within:opacity-100 group-hover:opacity-100 [@media(hover:none)]:opacity-100">
      <time :datetime="message.at" :title="full" class="px-1 text-[12px] text-fg-subtle">{{ time }}</time>
      <button
        v-if="message.text"
        class="grid h-7 w-7 place-items-center rounded-md text-fg-subtle hover:bg-surface-2 hover:text-fg"
        :aria-label="copied ? t('message.copied') : t('message.copy')"
        :title="t('message.copy')"
        @click="copy"
      >
        <Check v-if="copied" class="h-3.5 w-3.5 text-success" />
        <Copy v-else class="h-3.5 w-3.5" />
      </button>
    </div>
  </li>

  <!-- The agent could not answer -->
  <li v-else-if="message.role === 'error'" class="group" data-role="error">
    <div class="flex gap-3 rounded-2xl border border-danger/25 bg-danger-soft/50 p-4" role="alert">
      <span class="grid h-8 w-8 shrink-0 place-items-center rounded-full bg-danger-soft text-danger">
        <TriangleAlert class="h-4 w-4" />
      </span>
      <div class="min-w-0 flex-1">
        <p class="text-[14.5px] font-semibold text-fg">{{ t("message.errorTitle") }}</p>
        <p class="mt-1 whitespace-pre-wrap break-words text-[14px] text-fg-muted" dir="auto">{{ message.text }}</p>
        <button
          class="mt-3 inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-surface px-3 text-[13px] font-medium text-fg shadow-sm hover:border-line-strong"
          data-testid="retry"
          @click="retry(message)"
        >
          <RotateCcw class="h-3.5 w-3.5" />
          {{ t("message.retry") }}
        </button>
      </div>
    </div>
    <time :datetime="message.at" :title="full" class="mt-1 block px-1 text-[12px] text-fg-subtle opacity-0 transition-opacity group-hover:opacity-100">{{ time }}</time>
  </li>

  <!-- The agent -->
  <li v-else class="group" data-role="assistant" :aria-label="name" :aria-busy="message.streaming || undefined">
    <div v-if="message.streaming && !message.text" class="flex h-7 items-center gap-2.5 text-[14px] text-fg-subtle" data-testid="thinking">
      <span class="dz-dots flex gap-1" aria-hidden="true">
        <span class="h-1.5 w-1.5 rounded-full bg-signal" />
        <span class="h-1.5 w-1.5 rounded-full bg-signal" />
        <span class="h-1.5 w-1.5 rounded-full bg-signal" />
      </span>
      {{ t("message.thinking") }}
    </div>
    <Markdown v-else :source="message.text" :streaming="message.streaming" />
    <AttachmentList v-if="message.attachments.length" :attachments="message.attachments" class="mt-3" />
    <div
      v-if="!message.streaming"
      class="mt-1.5 flex h-7 items-center gap-1 transition-opacity focus-within:opacity-100 group-hover:opacity-100 [@media(hover:none)]:opacity-100"
      :class="last ? 'opacity-100' : 'opacity-0'"
    >
      <button
        class="grid h-7 w-7 place-items-center rounded-md text-fg-subtle hover:bg-surface-2 hover:text-fg"
        :aria-label="copied ? t('message.copied') : t('message.copy')"
        :title="t('message.copy')"
        data-testid="copy-message"
        @click="copy"
      >
        <Check v-if="copied" class="h-3.5 w-3.5 text-success" />
        <Copy v-else class="h-3.5 w-3.5" />
      </button>
      <time :datetime="message.at" :title="full" class="px-1 text-[12px] text-fg-subtle">{{ time }}</time>
    </div>
  </li>
</template>
