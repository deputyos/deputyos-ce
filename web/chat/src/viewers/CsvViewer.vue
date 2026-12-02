<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { onMounted, ref, shallowRef } from "vue";
import type { Attachment } from "../api";
import { extension } from "../lib/files";
import { parseDelimited } from "../lib/csv";
import { fetchText } from "./fetch";
import TableView from "./TableView.vue";
import ViewerLoading from "./ViewerLoading.vue";
import ViewerMessage from "./ViewerMessage.vue";

const props = defineProps<{ attachment: Attachment }>();
const rows = shallowRef<string[][] | null>(null);
const failed = ref(false);

onMounted(async () => {
  try {
    const { text } = await fetchText(props.attachment.url, 20_000_000);
    const tsv = extension(props.attachment.name) === "tsv" || props.attachment.mime.includes("tab-separated");
    rows.value = parseDelimited(text, tsv ? "\t" : undefined);
  } catch {
    failed.value = true;
  }
});
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <ViewerLoading v-else-if="!rows" />
  <TableView v-else :rows="rows" />
</template>
