<!--
  @ai-purpose: Tiny dependency-free bar chart for daily series (SVG, stretches to its container).
  @ai-context: `points` = [{ label, value, secondary? }]. `secondary` (e.g. failures) is drawn as
    a second colour at the bottom of the same bar. Native <title> tooltips; every bar has a minimum
    height when non-zero so a single event on a busy scale stays visible.
-->
<script setup>
import { computed } from 'vue';
import { compact } from '@/lib/format';

const props = defineProps({
  points: { type: Array, required: true },
  color: { type: String, default: 'var(--primary)' },
  secondaryColor: { type: String, default: 'var(--destructive)' },
  unit: { type: String, default: '' },
  height: { type: Number, default: 96 },
  /** Formats the first/last axis label. */
  formatLabel: { type: Function, default: (l) => l },
});

const W = 100;
const gap = 0.25;
const max = computed(() => Math.max(1, ...props.points.map((p) => p.value)));
const barW = computed(() => W / Math.max(1, props.points.length));
const bars = computed(() =>
  props.points.map((p, i) => {
    const h = p.value > 0 ? Math.max(3, (p.value / max.value) * (props.height - 4)) : 0;
    const h2 = p.secondary > 0 ? Math.min(h, Math.max(2, (p.secondary / max.value) * (props.height - 4))) : 0;
    return {
      x: i * barW.value + gap,
      w: Math.max(0.5, barW.value - gap * 2),
      y: props.height - h,
      h,
      y2: props.height - h2,
      h2,
      title: `${props.formatLabel(p.label)}: ${compact(p.value)}${props.unit ? ` ${props.unit}` : ''}${p.secondary ? ` (${compact(p.secondary)} failed)` : ''}`,
    };
  }),
);
const total = computed(() => props.points.reduce((sum, p) => sum + p.value, 0));
</script>

<template>
  <div>
    <svg :viewBox="`0 0 ${W} ${height}`" preserveAspectRatio="none" class="block w-full" :style="{ height: `${height}px` }" role="img">
      <line x1="0" :x2="W" :y1="height - 0.5" :y2="height - 0.5" stroke="var(--border)" stroke-width="1" vector-effect="non-scaling-stroke" />
      <g v-for="(b, i) in bars" :key="i">
        <rect :x="b.x" :y="0" :width="b.w" :height="height" fill="transparent"><title>{{ b.title }}</title></rect>
        <rect v-if="b.h" :x="b.x" :y="b.y" :width="b.w" :height="b.h" :fill="color" rx="0.4" opacity="0.9"><title>{{ b.title }}</title></rect>
        <rect v-if="b.h2" :x="b.x" :y="b.y2" :width="b.w" :height="b.h2" :fill="secondaryColor" rx="0.4"><title>{{ b.title }}</title></rect>
      </g>
    </svg>
    <div class="mt-1 flex justify-between text-[11px] text-muted-foreground">
      <span>{{ points.length ? formatLabel(points[0].label) : '' }}</span>
      <span v-if="total === 0">no activity yet</span>
      <span>{{ points.length ? formatLabel(points[points.length - 1].label) : '' }}</span>
    </div>
  </div>
</template>
