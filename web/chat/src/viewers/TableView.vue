<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// A grid with a sticky header and row numbers. Long tables show their first
// MAX rows: the whole file is a download away.
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { formatNumber } from "../lib/format";

const MAX = 1000;
const props = defineProps<{ rows: string[][]; total?: number }>();
const { t } = useI18n();

const header = computed(() => props.rows[0] ?? []);
const body = computed(() => props.rows.slice(1, MAX + 1));
const width = computed(() => props.rows.reduce((w, r) => Math.max(w, r.length), 0));
const columns = computed(() => Array.from({ length: width.value }, (_, i) => i));
const count = computed(() => props.total ?? props.rows.length - 1);
const numeric = (value: string) => /^[-+]?[$€£¥]?\d[\d,.\s]*%?$/.test(value.trim());
</script>

<template>
  <div class="flex h-full flex-col">
    <div class="dz-scroll min-h-0 flex-1 overflow-auto" data-testid="table-view">
      <table class="w-max min-w-[50%] border-separate border-spacing-0 text-[13px]">
        <thead>
          <tr>
            <th class="sticky start-0 top-0 z-20 w-12 border-b border-e border-line bg-surface-2 px-2 py-2 text-end font-mono text-[11px] font-normal text-fg-subtle" />
            <th
              v-for="c in columns"
              :key="c"
              class="sticky top-0 z-10 whitespace-nowrap border-b border-e border-line bg-surface-2 px-3 py-2 text-start font-semibold text-fg"
            >
              {{ header[c] ?? "" }}
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="(row, r) in body" :key="r" class="group/row">
            <td class="sticky start-0 z-[5] border-b border-e border-line/70 bg-surface-2/95 px-2 py-1.5 text-end font-mono text-[11px] text-fg-subtle">{{ r + 1 }}</td>
            <td
              v-for="c in columns"
              :key="c"
              class="max-w-[28rem] truncate whitespace-nowrap border-b border-e border-line/70 bg-surface px-3 py-1.5 text-fg group-hover/row:bg-surface-2"
              :class="numeric(row[c] ?? '') && 'text-end tabular-nums'"
              :title="(row[c] ?? '').length > 40 ? row[c] : undefined"
            >
              {{ row[c] ?? "" }}
            </td>
          </tr>
        </tbody>
      </table>
    </div>
    <p v-if="count > body.length" class="shrink-0 border-t border-line bg-surface px-4 py-2 text-[12.5px] text-fg-muted">
      {{ t("viewer.rows", { shown: formatNumber(body.length), total: formatNumber(count) }) }}
    </p>
  </div>
</template>
