<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// One series over time: a 2 px line in the accent, a soft area under it, a
// recessive baseline, and a hover crosshair with the value and time. No
// legend — the label names the series.
import { computed, ref } from "vue";

const props = withDefaults(
  defineProps<{
    /** Points in time order. */
    points: { at: number; value: number }[];
    label: string;
    /** Upper bound of the scale (e.g. 100 for percentages). */
    max?: number;
    format?: (value: number) => string;
    height?: number;
  }>(),
  { max: undefined, format: (v: number) => `${Math.round(v)}`, height: 40 },
);

const width = 240;
const hover = ref<number | null>(null);

const scaleMax = computed(() => props.max ?? Math.max(1, ...props.points.map((p) => p.value)) * 1.1);
const coords = computed(() => {
  const n = props.points.length;
  const h = props.height - 4;
  return props.points.map((p, i) => ({
    x: n === 1 ? width : (i / (n - 1)) * width,
    y: 2 + h - (Math.min(p.value, scaleMax.value) / scaleMax.value) * h,
    point: p,
  }));
});
const line = computed(() => coords.value.map((c, i) => `${i ? "L" : "M"}${c.x.toFixed(1)},${c.y.toFixed(1)}`).join(" "));
const area = computed(() =>
  coords.value.length ? `${line.value} L${width},${props.height} L0,${props.height} Z` : "",
);
const summary = computed(() => {
  if (!props.points.length) return `${props.label}: no data yet`;
  const values = props.points.map((p) => p.value);
  return `${props.label}: now ${props.format(values[values.length - 1])}, low ${props.format(Math.min(...values))}, high ${props.format(Math.max(...values))}`;
});

function onMove(event: PointerEvent) {
  const box = (event.currentTarget as SVGElement).getBoundingClientRect();
  const x = ((event.clientX - box.left) / box.width) * width;
  let best = 0;
  coords.value.forEach((c, i) => {
    if (Math.abs(c.x - x) < Math.abs(coords.value[best].x - x)) best = i;
  });
  hover.value = coords.value.length ? best : null;
}

function time(at: number) {
  return new Date(at * 1000).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
}
</script>

<template>
  <!-- Time runs left to right in every language. -->
  <div class="relative" dir="ltr">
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
      <path v-if="area" :d="area" class="fill-accent/10" />
      <path v-if="line" :d="line" class="stroke-accent" fill="none" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke" />
      <template v-if="hover !== null && coords[hover]">
        <line :x1="coords[hover].x" :x2="coords[hover].x" :y1="0" :y2="height" class="stroke-line-strong" stroke-width="1" vector-effect="non-scaling-stroke" />
      </template>
    </svg>
    <span
      v-if="hover !== null && coords[hover]"
      class="pointer-events-none absolute top-0 z-10 -translate-x-1/2 -translate-y-full whitespace-nowrap rounded-md border border-line bg-surface px-2 py-1 text-[12px] text-fg shadow-sm"
      :style="{ left: `${(coords[hover].x / width) * 100}%` }"
    >
      <span class="font-medium tabular-nums">{{ format(coords[hover].point.value) }}</span>
      <span class="ms-1.5 text-fg-subtle">{{ time(coords[hover].point.at) }}</span>
    </span>
  </div>
</template>
