<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import type { Attachment } from "../api";
import { fileKind, typeLabel } from "../lib/files";
import { formatSize } from "../lib/format";
import { state } from "../store";
import FileIcon from "./FileIcon.vue";

const props = defineProps<{ attachments: Attachment[]; end?: boolean }>();
const { t } = useI18n();

const images = computed(() => props.attachments.filter((a) => fileKind(a.name, a.mime) === "image"));
const others = computed(() => props.attachments.filter((a) => fileKind(a.name, a.mime) !== "image"));
</script>

<template>
  <div class="flex flex-col gap-2" :class="end && 'items-end'" data-testid="attachments">
    <div v-if="images.length" class="flex flex-wrap gap-2" :class="end && 'justify-end'">
      <button
        v-for="image in images"
        :key="image.id"
        class="group relative overflow-hidden rounded-2xl border border-line bg-surface-2 transition hover:shadow-dz focus-visible:ring-2"
        :class="images.length === 1 ? 'max-w-[min(20rem,100%)]' : 'h-28 w-28 sm:h-32 sm:w-32'"
        :aria-label="t('message.open', { name: image.name })"
        data-testid="attachment-image"
        @click="state.viewing = image"
      >
        <img
          :src="image.url"
          :alt="image.name"
          loading="lazy"
          decoding="async"
          class="transition-transform duration-300 group-hover:scale-[1.02]"
          :class="images.length === 1 ? 'max-h-72 w-auto object-contain' : 'h-full w-full object-cover'"
        />
      </button>
    </div>
    <div v-if="others.length" class="flex flex-wrap gap-2" :class="end && 'justify-end'">
      <button
        v-for="file in others"
        :key="file.id"
        class="flex w-[15.5rem] max-w-full items-center gap-3 rounded-xl border border-line bg-surface p-2.5 pe-3.5 text-start shadow-sm transition-[border-color,box-shadow] hover:border-line-strong hover:shadow-dz"
        :aria-label="t('message.open', { name: file.name })"
        data-testid="attachment-file"
        @click="state.viewing = file"
      >
        <FileIcon :name="file.name" :mime="file.mime" class="h-10 w-10" />
        <span class="min-w-0 flex-1">
          <span class="block truncate text-[13.5px] font-medium text-fg">{{ file.name }}</span>
          <span class="block truncate text-[12px] text-fg-subtle">{{ typeLabel(file.name, file.mime) }} · {{ formatSize(file.size) }}</span>
        </span>
      </button>
    </div>
  </div>
</template>
