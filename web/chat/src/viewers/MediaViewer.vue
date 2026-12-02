<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { ref } from "vue";
import { Music } from "@lucide/vue";
import type { Attachment } from "../api";
import type { FileKind } from "../lib/files";
import ViewerMessage from "./ViewerMessage.vue";

defineProps<{ attachment: Attachment; kind: FileKind }>();
const failed = ref(false);
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <div v-else class="flex h-full items-center justify-center p-4 sm:p-8">
    <video
      v-if="kind === 'video'"
      :src="attachment.url"
      controls
      playsinline
      preload="metadata"
      class="max-h-full max-w-full rounded-xl bg-black shadow-dz-lg"
      data-testid="video-player"
      @error="failed = true"
    />
    <div v-else class="flex w-full max-w-md flex-col items-center gap-6 rounded-3xl border border-line bg-surface p-8 shadow-dz">
      <span class="grid h-20 w-20 place-items-center rounded-3xl bg-accent-soft text-accent"><Music class="h-9 w-9" /></span>
      <audio :src="attachment.url" controls preload="metadata" class="w-full" data-testid="audio-player" @error="failed = true" />
    </div>
  </div>
</template>
