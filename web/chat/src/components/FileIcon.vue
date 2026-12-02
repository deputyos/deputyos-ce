<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { computed } from "vue";
import { File, FileAudio, FileCode, FileImage, FileJson, FileSpreadsheet, FileText, FileVideo, Globe } from "@lucide/vue";
import { fileKind } from "../lib/files";

const props = defineProps<{ name: string; mime: string }>();
const kind = computed(() => fileKind(props.name, props.mime));
const icon = computed(
  () =>
    ({
      image: FileImage,
      pdf: FileText,
      csv: FileSpreadsheet,
      sheet: FileSpreadsheet,
      json: FileJson,
      audio: FileAudio,
      video: FileVideo,
      markdown: FileText,
      html: Globe,
      code: FileCode,
      text: FileText,
      other: File,
    })[kind.value],
);
// A colour per family, from the token palette.
const tone = computed(
  () =>
    ({
      image: "bg-info-soft text-info",
      pdf: "bg-danger-soft text-danger",
      csv: "bg-success-soft text-success",
      sheet: "bg-success-soft text-success",
      json: "bg-warning-soft text-warning",
      audio: "bg-accent-soft text-accent",
      video: "bg-accent-soft text-accent",
      markdown: "bg-surface-3 text-fg-muted",
      html: "bg-info-soft text-info",
      code: "bg-warning-soft text-warning",
      text: "bg-surface-3 text-fg-muted",
      other: "bg-surface-3 text-fg-muted",
    })[kind.value],
);
</script>

<template>
  <span class="grid shrink-0 place-items-center rounded-lg" :class="tone" aria-hidden="true">
    <component :is="icon" class="h-[55%] w-[55%]" />
  </span>
</template>
