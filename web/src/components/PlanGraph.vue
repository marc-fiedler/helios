<!-- @ai-purpose: The plan's agent DAG, left to right (hand-rolled SVG, guideline §11). -->
<script setup>
import { computed } from 'vue';

const props = defineProps({
  /** Run agents: { step, role, status, wait_for_agent }. */
  agents: { type: Array, required: true },
});

const W = 170;
const H = 44;
const GAP_X = 56;
const GAP_Y = 14;

const COLOR = {
  succeeded: 'var(--success)',
  failed: 'var(--destructive)',
  running: 'var(--flare)',
  skipped: 'var(--muted-foreground)',
  cancelled: 'var(--warning)',
  pending: 'var(--muted-foreground)',
};

const layout = computed(() => {
  const byStep = new Map(props.agents.map((a) => [a.step, a]));
  const level = new Map();
  const depth = (step, seen = new Set()) => {
    if (level.has(step)) return level.get(step);
    if (seen.has(step)) return 0;
    seen.add(step);
    const deps = (byStep.get(step)?.wait_for_agent ?? []).filter((d) => byStep.has(d));
    const d = deps.length ? 1 + Math.max(...deps.map((x) => depth(x, seen))) : 0;
    level.set(step, d);
    return d;
  };
  const rows = [];
  const nodes = props.agents.map((a) => {
    const column = depth(a.step);
    const row = (rows[column] = (rows[column] ?? -1) + 1);
    return { ...a, x: column * (W + GAP_X) + 1, y: row * (H + GAP_Y) + 1 };
  });
  const at = new Map(nodes.map((n) => [n.step, n]));
  const edges = nodes.flatMap((n) =>
    (n.wait_for_agent ?? []).filter((d) => at.has(d)).map((d) => {
      const from = at.get(d);
      const x1 = from.x + W;
      const y1 = from.y + H / 2;
      const x2 = n.x;
      const y2 = n.y + H / 2;
      return `M ${x1} ${y1} C ${x1 + GAP_X / 2} ${y1}, ${x2 - GAP_X / 2} ${y2}, ${x2} ${y2}`;
    }),
  );
  return {
    nodes,
    edges,
    width: rows.length * (W + GAP_X) - GAP_X + 2,
    height: (Math.max(...rows, 0) + 1) * (H + GAP_Y) - GAP_Y + 2,
  };
});
</script>

<template>
  <div class="overflow-x-auto">
    <svg :width="layout.width" :height="layout.height" role="img" aria-label="Agent dependency graph">
      <path v-for="(d, i) in layout.edges" :key="i" :d="d" fill="none" stroke="var(--muted-foreground)" stroke-width="1.5" opacity="0.6" />
      <g v-for="n in layout.nodes" :key="n.step">
        <rect :x="n.x" :y="n.y" :width="W" :height="H" rx="6" fill="var(--secondary)" :stroke="COLOR[n.status] ?? 'var(--border)'" />
        <text :x="n.x + 10" :y="n.y + 18" fill="var(--foreground)" font-size="12">{{ n.step }} · {{ n.role.slice(0, 20) }}</text>
        <text :x="n.x + 10" :y="n.y + 34" :fill="COLOR[n.status] ?? 'var(--muted-foreground)'" font-size="11">{{ n.status }}</text>
      </g>
    </svg>
  </div>
</template>
