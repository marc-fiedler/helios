<!--
  @ai-purpose: Timeline of a run's phases and agents (hand-rolled SVG-free bars from span events).
  @ai-context: Rows come from span.started / span.finished pairs; skipped agents have no span and are
    added from the agent list. Colours per docs/DESIGN_GUIDELINE.md §6.
-->
<script setup>
import { computed } from 'vue';
import { duration } from '@/lib/format';

const props = defineProps({
  detail: { type: Object, required: true },
  selected: { type: String, default: '' },
});
const emit = defineEmits(['select']);

function colour(name, status) {
  if (status === 'error' || status === 'timeout') return 'var(--destructive)';
  if (name === 'prepare') return 'var(--muted-foreground)';
  if (name === 'plan') return 'var(--halo)';
  if (name === 'ack' || name === 'synthesis') return 'var(--primary)';
  return 'var(--flare)';
}

const rows = computed(() => {
  const { run, events, agents, llm_calls: calls, active } = props.detail;
  const start = new Date(run.started_at).getTime();
  const end = run.finished_at ? new Date(run.finished_at).getTime() : Date.now();
  const spans = new Map();
  for (const e of events) {
    if (e.kind === 'span.started') spans.set(e.span_id, { id: e.span_id, name: e.payload.name, from: new Date(e.ts).getTime(), to: null, status: active ? 'running' : 'ok' });
    if (e.kind === 'span.finished' && spans.has(e.span_id)) Object.assign(spans.get(e.span_id), { to: new Date(e.ts).getTime(), status: e.payload.status });
  }
  const list = [...spans.values()].filter((s) => s.name !== 'execute').sort((a, b) => a.from - b.from);
  if (list.length) list.unshift({ id: 'prepare', name: 'prepare', from: start, to: list[0].from, status: 'ok' });
  for (const a of agents.filter((a) => a.status === 'skipped')) {
    list.push({ id: `skipped-${a.step}`, name: `agent ${a.step} ${a.role}`, from: end, to: end, status: 'skipped' });
  }
  const total = Math.max(1, end - start);
  return list.map((s) => {
    const agent = agents.find((a) => s.name === `agent ${a.step} ${a.role}`);
    const own = events.filter((e) => e.span_id === s.id);
    const callIds = new Set(own.filter((e) => e.kind === 'llm.request').map((e) => e.payload.call_id));
    const spanCalls = calls.filter((c) => callIds.has(c.id));
    const tools = own.filter((e) => e.kind === 'tool.called').length;
    const left = Math.min(99, (100 * (s.from - start)) / total);
    return {
      ...s,
      calls: spanCalls,
      agent,
      events: own,
      left,
      width: Math.max(0.6, Math.min(100 - left, (100 * ((s.to ?? end) - s.from)) / total)),
      time: duration((s.to ?? end) - s.from),
      colour: colour(s.name, s.status),
      hint: [...new Set(spanCalls.map((c) => c.model))].join(', ') + (tools ? ` · ${tools} tool calls` : ''),
    };
  });
});
</script>

<template>
  <div class="space-y-1">
    <button
      v-for="row in rows"
      :key="row.id"
      class="flex w-full cursor-pointer items-center gap-3 rounded-md px-1 py-1 text-left hover:bg-muted"
      :class="selected === row.id ? 'bg-accent' : ''"
      @click="emit('select', row)"
    >
      <span class="w-48 shrink-0 truncate text-xs" :title="row.name">{{ row.name }}</span>
      <span class="relative h-4 min-w-0 flex-1">
        <span
          class="absolute top-0 h-4 rounded-sm"
          :class="row.status === 'skipped' ? 'hatched' : ''"
          :style="{ left: `${row.left}%`, width: `${row.width}%`, background: row.status === 'skipped' ? undefined : row.colour }"
        />
      </span>
      <span class="w-16 shrink-0 text-right text-xs">{{ row.status === 'skipped' ? 'skipped' : row.time }}</span>
      <span class="hidden w-56 shrink-0 truncate text-xs text-muted-foreground lg:block" :title="row.hint">{{ row.hint }}</span>
    </button>
  </div>
</template>

<style scoped>
.hatched {
  min-width: 12px;
  background: repeating-linear-gradient(45deg, var(--muted-foreground) 0 2px, transparent 2px 5px);
}
</style>
