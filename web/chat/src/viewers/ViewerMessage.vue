<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// Shown for files with no preview, and when a viewer fails.
import { useI18n } from "vue-i18n";
import { Download } from "@lucide/vue";
import type { Attachment } from "../api";
import { typeLabel } from "../lib/files";
import { formatSize } from "../lib/format";
import FileIcon from "../components/FileIcon.vue";

defineProps<{ attachment?: Attachment; error?: unknown }>();
const { t } = useI18n();
</script>

<template>
  <div class="flex h-full items-center justify-center p-6" data-testid="viewer-fallback">
    <div class="flex w-full max-w-sm flex-col items-center rounded-2xl border border-line bg-surface px-6 py-8 text-center shadow-dz">
      <FileIcon v-if="attachment" :name="attachment.name" :mime="attachment.mime" class="h-14 w-14 rounded-2xl" />
      <p v-if="attachment" class="mt-4 max-w-full truncate text-[15px] font-semibold">{{ attachment.name }}</p>
      <p v-if="attachment" class="mt-0.5 text-[12.5px] text-fg-subtle">{{ attachment.mime || typeLabel(attachment.name, "") }} · {{ formatSize(attachment.size) }}</p>
      <p class="mt-4 text-[14px] text-fg-muted">{{ error ? t("viewer.failed") : t("viewer.noPreview") }}</p>
      <a
        v-if="attachment"
        :href="attachment.url"
        :download="attachment.name"
        class="mt-5 inline-flex h-10 items-center gap-2 rounded-xl bg-accent px-4 text-[14px] font-medium text-accent-fg shadow-sm hover:bg-accent-hover"
      >
        <Download class="h-4 w-4" />
        {{ t("message.download") }}
      </a>
    </div>
  </div>
</template>
