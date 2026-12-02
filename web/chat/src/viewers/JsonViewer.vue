<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
import { onMounted, ref, shallowRef } from "vue";
import type { Attachment } from "../api";
import { fetchText } from "./fetch";
import JsonNode from "./JsonNode.vue";
import TextViewer from "./TextViewer.vue";
import ViewerLoading from "./ViewerLoading.vue";
import ViewerMessage from "./ViewerMessage.vue";

const props = defineProps<{ attachment: Attachment }>();
const data = shallowRef<{ value: unknown } | null>(null);
const failed = ref(false);
const invalid = ref(false);

onMounted(async () => {
  try {
    const { text, truncated } = await fetchText(props.attachment.url, 10_000_000);
    if (truncated) return void (invalid.value = true);
    data.value = { value: JSON.parse(text) };
  } catch (err) {
    if (err instanceof SyntaxError) invalid.value = true;
    else failed.value = true;
  }
});
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <!-- Not valid JSON (or too big to parse here): show it as text. -->
  <TextViewer v-else-if="invalid" :attachment="attachment" kind="code" />
  <ViewerLoading v-else-if="!data" />
  <div v-else class="dz-scroll h-full overflow-auto bg-surface px-4 py-4 sm:px-6" dir="ltr" data-testid="json-view">
    <ul class="ps-5 font-mono text-[13px]">
      <JsonNode :value="data.value" :depth="0" />
    </ul>
  </div>
</template>
