<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// Network use over time: received and sent on one scale (same unit), as two
// 2 px lines with a soft wash, end dots ringed in the surface colour, a
// legend that names each series (identity never by colour alone), a hover
// crosshair with both values and the time, and an accessible summary plus a
// screen-reader table. A missing reading breaks the line instead of
// pretending it was zero.
import { computed, ref } from "vue";

type Point = { at: number; rx: number | null; tx: number | null };

const props = withDefaults(
  defineProps<{
    /** Points in time order; rates in bytes per second. */
    points: Point[];
    /** Accessible name of the chart, e.g. "Network use of this computer". */
    label: string;
    receivedLabel: string;
    sentLabel: string;
    format?: (bytesPerSecond: number) => string;
    height?: number;
    /** Smaller legend, for rows in a list. */
    compact?: boolean;
  }>(),
  { format: (v: number) => `${Math.round(v)} B/s`, height: 64, compact: false },
);

const width = 240;
const pad = 5;
const hover = ref<number | null>(null);

const series = [
  { key: "rx" as const, stroke: "stroke-chart-1", fill: "fill-chart-1", dot: "bg-chart-1" },
  { key: "tx" as const, stroke: "stroke-chart-2", fill: "fill-chart-2", dot: "bg-chart-2" },
];

const scaleMax = computed(() => {
  const values = props.points.flatMap((p) => [p.rx ?? 0, p.tx ?? 0]);
  return Math.max(1, ...values) * 1.1;
});
const xs = computed(() => {
  const n = props.points.length;
  return props.points.map((_, i) => (n === 1 ? width : (i / (n - 1)) * width));
});
const y = (value: number) => pad + (props.height - pad * 2) * (1 - Math.min(value, scaleMax.value) / scaleMax.value);

/** Runs of consecutive readings (a missing one breaks the line). */
function runs(key: "rx" | "tx"): { x: number; y: number }[][] {
  const out: { x: number; y: number }[][] = [];
  let current: { x: number; y: number }[] = [];
  props.points.forEach((p, i) => {
    const v = p[key];
    if (v === null || v === undefined) {
      if (current.length) out.push(current);
      current = [];
    } else {
      current.push({ x: xs.value[i], y: y(v) });
    }
  });
  if (current.length) out.push(current);
  return out;
}

const paths = computed(() =>
  series.map((s) => {
    const parts = runs(s.key);
    const line = parts
      .map((run) => run.map((c, i) => `${i ? "L" : "M"}${c.x.toFixed(1)},${c.y.toFixed(1)}`).join(" "))
      .join(" ");
    const area = parts
      .filter((run) => run.length > 1)
      .map(
        (run) =>
          run.map((c, i) => `${i ? "L" : "M"}${c.x.toFixed(1)},${c.y.toFixed(1)}`).join(" ") +
          ` L${run[run.length - 1].x.toFixed(1)},${props.height} L${run[0].x.toFixed(1)},${props.height} Z`,
      )
      .join(" ");
    const last = parts.length ? parts[parts.length - 1][parts[parts.length - 1].length - 1] : null;
    return { ...s, line, area, last };
  }),
);

const latest = computed(() => [...props.points].reverse().find((p) => p.rx !== null || p.tx !== null) ?? null);

const summary = computed(() => {
  const readings = props.points.filter((p) => p.rx !== null && p.tx !== null);
  if (!readings.length) return `${props.label}: no data yet`;
  const peak = (key: "rx" | "tx") => Math.max(...readings.map((p) => p[key] as number));
  const now = readings[readings.length - 1];
  return `${props.label}: now ${props.receivedLabel.toLowerCase()} ${props.format(now.rx as number)}, ${props.sentLabel.toLowerCase()} ${props.format(now.tx as number)}; highest ${props.format(peak("rx"))} and ${props.format(peak("tx"))}`;
});

function onMove(event: PointerEvent) {
  const box = (event.currentTarget as SVGElement).getBoundingClientRect();
  const x = ((event.clientX - box.left) / box.width) * width;
  let best = 0;
  xs.value.forEach((cx, i) => {
    if (Math.abs(cx - x) < Math.abs(xs.value[best] - x)) best = i;
  });
  hover.value = xs.value.length ? best : null;
}

function time(at: number) {
  return new Date(at * 1000).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}

const tableRows = computed(() => props.points.filter((p) => p.rx !== null && p.tx !== null).slice(-12));
</script>

<template>
  <div>
    <!-- Legend: always present for two series; values in text colours. -->
    <div class="flex flex-wrap items-center gap-x-4 gap-y-1" :class="compact ? 'text-[11px]' : 'text-[12px]'">
      <span v-for="s in series" :key="s.key" class="inline-flex items-center gap-1.5 text-fg-muted">
        <span class="inline-block h-2 w-2 rounded-full" :class="s.dot" aria-hidden="true" />
        {{ s.key === "rx" ? receivedLabel : sentLabel }}
        <span v-if="latest && latest[s.key] !== null" class="font-medium tabular-nums text-fg">{{ format(latest[s.key] as number) }}</span>
      </span>
    </div>
    <!-- Time runs left to right in every language. -->
    <div class="relative mt-1.5" dir="ltr">
      <svg
        :viewBox="`0 0 ${width} ${height}`"
        preserveAspectRatio="none"
        class="block w-full overflow-visible"
        :style="{ height: `${height}px` }"
        role="img"
        :aria-label="summary"
        @pointermove="onMove"
        @pointerleave="hover = null"
      >
        <line :x1="0" :x2="width" :y1="height - 0.5" :y2="height - 0.5" class="stroke-line" stroke-width="1" vector-effect="non-scaling-stroke" />
        <path v-for="p in paths" v-show="p.area" :key="`a-${p.key}`" :d="p.area" :class="p.fill" fill-opacity="0.1" />
        <path
          v-for="p in paths"
          v-show="p.line"
          :key="`l-${p.key}`"
          :d="p.line"
          :class="p.stroke"
          fill="none"
          stroke-width="2"
          stroke-linejoin="round"
          stroke-linecap="round"
          vector-effect="non-scaling-stroke"
        />
        <line
          v-if="hover !== null"
          :x1="xs[hover]"
          :x2="xs[hover]"
          :y1="0"
          :y2="height"
          class="stroke-line-strong"
          stroke-width="1"
          vector-effect="non-scaling-stroke"
        />
      </svg>
      <!-- End dots: HTML so they stay round in the stretched plot. -->
      <span
        v-for="p in paths.filter((p) => p.last)"
        :key="`d-${p.key}`"
        class="pointer-events-none absolute h-2 w-2 -translate-x-1/2 -translate-y-1/2 rounded-full ring-2 ring-surface"
        :class="p.dot"
        :style="{ left: `${(p.last!.x / width) * 100}%`, top: `${p.last!.y}px` }"
        aria-hidden="true"
      />
      <span
        v-if="hover !== null && points[hover]"
        class="pointer-events-none absolute top-0 z-10 -translate-x-1/2 -translate-y-full whitespace-nowrap rounded-md border border-line bg-surface px-2 py-1 text-[12px] text-fg shadow-sm"
        :style="{ left: `${(xs[hover] / width) * 100}%` }"
      >
        <span class="text-fg-subtle">{{ time(points[hover].at) }}</span>
        <template v-for="s in series" :key="`t-${s.key}`">
          <span class="ms-2 inline-flex items-center gap-1">
            <span class="inline-block h-1.5 w-1.5 rounded-full" :class="s.dot" aria-hidden="true" />
            <span class="tabular-nums">{{ points[hover][s.key] === null ? "–" : format(points[hover][s.key] as number) }}</span>
          </span>
        </template>
      </span>
    </div>
    <table class="sr-only">
      <caption>{{ label }}</caption>
      <thead>
        <tr><th scope="col">Time</th><th scope="col">{{ receivedLabel }}</th><th scope="col">{{ sentLabel }}</th></tr>
      </thead>
      <tbody>
        <tr v-for="row in tableRows" :key="row.at">
          <td>{{ time(row.at) }}</td>
          <td>{{ format(row.rx as number) }}</td>
          <td>{{ format(row.tx as number) }}</td>
        </tr>
      </tbody>
    </table>
  </div>
</template>
