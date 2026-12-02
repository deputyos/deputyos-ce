<!-- SPDX-License-Identifier: Apache-2.0 -->
<script setup lang="ts">
// A single ratio against a limit. The fill carries severity (accent →
// warning → danger); the track is a lighter step of the same hue so the
// state reads across the whole bar. The figures are text, never colour alone.
import { computed } from "vue";

const props = withDefaults(
  defineProps<{
    value: number;
    max: number;
    label: string;
    /** Text after the label, e.g. "2.1 of 4 GB". */
    detail?: string;
    /** Fractions at which the fill turns warning / danger. */
    warnAt?: number;
    dangerAt?: number;
    /** A second, lighter fill behind the value (e.g. memory the agent has). */
    reserved?: number;
  }>(),
  { detail: "", warnAt: 0.75, dangerAt: 0.9, reserved: undefined },
);

const fraction = computed(() => (props.max > 0 ? Math.min(1, Math.max(0, props.value / props.max)) : 0));
const reservedFraction = computed(() =>
  props.reserved === undefined || props.max <= 0 ? null : Math.min(1, Math.max(fraction.value, props.reserved / props.max)),
);
const tone = computed(() => (fraction.value >= props.dangerAt ? "danger" : fraction.value >= props.warnAt ? "warning" : "accent"));
</script>

<template>
  <div class="min-w-0">
    <div class="flex items-baseline justify-between gap-3 text-[13px]">
      <span class="text-fg-muted">{{ label }}</span>
      <span class="truncate tabular-nums text-fg">{{ detail }}</span>
    </div>
    <div
      class="relative mt-1.5 h-2 overflow-hidden rounded-full"
      :class="{ 'bg-accent/15': tone === 'accent', 'bg-warning/15': tone === 'warning', 'bg-danger/15': tone === 'danger' }"
      role="meter"
      :aria-label="label"
      :aria-valuenow="Math.round(value)"
      :aria-valuemin="0"
      :aria-valuemax="Math.round(max)"
      :aria-valuetext="detail || undefined"
    >
      <div
        v-if="reservedFraction !== null"
        class="absolute inset-y-0 start-0 rounded-full"
        :class="{ 'bg-accent/30': tone === 'accent', 'bg-warning/30': tone === 'warning', 'bg-danger/30': tone === 'danger' }"
        :style="{ width: `${reservedFraction * 100}%` }"
      />
      <div
        class="absolute inset-y-0 start-0 rounded-full transition-[width] duration-500"
        :class="{ 'bg-accent': tone === 'accent', 'bg-warning': tone === 'warning', 'bg-danger': tone === 'danger' }"
        :style="{ width: `${fraction * 100}%` }"
      />
    </div>
  </div>
</template>
