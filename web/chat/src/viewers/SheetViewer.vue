<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// Spreadsheets (XLSX, XLS, ODS…) read by SheetJS, one tab per sheet.
import { computed, onMounted, ref, shallowRef } from "vue";
import { read, utils, type WorkBook } from "xlsx";
import type { Attachment } from "../api";
import { fetchBytes } from "./fetch";
import TableView from "./TableView.vue";
import ViewerLoading from "./ViewerLoading.vue";
import ViewerMessage from "./ViewerMessage.vue";

const props = defineProps<{ attachment: Attachment }>();
const book = shallowRef<WorkBook | null>(null);
const active = ref(0);
const failed = ref(false);

onMounted(async () => {
  try {
    book.value = read(await fetchBytes(props.attachment.url), { type: "array", sheetRows: 1001, dense: true });
  } catch {
    failed.value = true;
  }
});

const total = computed(() => {
  const b = book.value;
  const ref = b?.Sheets[b.SheetNames[active.value]]?.["!fullref"] ?? b?.Sheets[b.SheetNames[active.value]]?.["!ref"];
  return ref ? utils.decode_range(ref).e.r : undefined;
});
const rows = computed<string[][]>(() => {
  const b = book.value;
  if (!b) return [];
  const sheet = b.Sheets[b.SheetNames[active.value]];
  return utils.sheet_to_json<string[]>(sheet, { header: 1, raw: false, defval: "", blankrows: false });
});
</script>

<template>
  <ViewerMessage v-if="failed" :attachment="attachment" error />
  <ViewerLoading v-else-if="!book" />
  <div v-else class="flex h-full flex-col">
    <div class="min-h-0 flex-1"><TableView :rows="rows" :total="total" /></div>
    <div v-if="book.SheetNames.length > 1" class="dz-scroll flex shrink-0 gap-1 overflow-x-auto border-t border-line bg-surface px-2 py-1.5" role="tablist">
      <button
        v-for="(name, i) in book.SheetNames"
        :key="name"
        role="tab"
        :aria-selected="i === active"
        class="h-8 shrink-0 whitespace-nowrap rounded-lg px-3 text-[13px] font-medium transition-colors"
        :class="i === active ? 'bg-accent-soft text-accent' : 'text-fg-muted hover:bg-surface-2 hover:text-fg'"
        data-testid="sheet-tab"
        @click="active = i"
      >
        {{ name }}
      </button>
    </div>
  </div>
</template>
