<!-- @ai-purpose: One run: summary, plan, model calls and the event log. Polls while active. -->
<script setup>
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { toast } from 'vue-sonner';
import CallPanel from '@/components/CallPanel.vue';
import ConfirmDialog from '@/components/ConfirmDialog.vue';
import PageContainer from '@/components/PageContainer.vue';
import PageHeader from '@/components/PageHeader.vue';
import PlanGraph from '@/components/PlanGraph.vue';
import StatTile from '@/components/StatTile.vue';
import Waterfall from '@/components/Waterfall.vue';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Skeleton } from '@/components/ui/skeleton';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { api } from '@/lib/api';
import { clock, compact, duration, rate, shortId, statusLabel, statusVariant } from '@/lib/format';
import { navigate, setCrumb } from '@/lib/router';
import { NAV } from '@/nav';

const props = defineProps({ runId: { type: String, required: true } });

const detail = ref(null);
const call = ref(null);
const kind = ref('all');
const showRaw = ref(false);
const span = ref(null);
const cancelOpen = ref(false);

async function cancelRun() {
  try {
    await api.cancelRun(props.runId);
    toast.success('Stop requested');
    await load();
  } catch (e) {
    toast.error(e.message);
  }
}
let timer;
let gone = false;

async function load() {
  try {
    detail.value = await api.trace(props.runId);
    setCrumb(`Run ${shortId(props.runId)}`);
    if (detail.value.active) schedule();
  } catch (e) {
    toast.error(e.message);
  }
}

// While the run works, ask only for new events; reload the whole detail when something arrived.
function schedule() {
  clearTimeout(timer);
  if (gone) return;
  timer = setTimeout(async () => {
    try {
      const last = detail.value.events.at(-1)?.id ?? 0;
      const page = await api.traceEvents(props.runId, last);
      if (page.events.length || !page.active) await load();
      else schedule();
    } catch {
      schedule();
    }
  }, 2000);
}

onMounted(load);
onBeforeUnmount(() => {
  gone = true;
  clearTimeout(timer);
});

const run = computed(() => detail.value?.run);
const elapsed = computed(() => (run.value ? new Date(run.value.finished_at ?? Date.now()) - new Date(run.value.started_at) : null));
const throughput = computed(() => {
  const rates = (detail.value?.llm_calls ?? []).map((c) => c.tokens_per_sec).filter(Boolean);
  return rate(rates.length ? rates.reduce((a, b) => a + b, 0) / rates.length : null);
});
const byPurpose = computed(() => {
  const sums = {};
  for (const c of detail.value?.llm_calls ?? []) sums[c.purpose] = (sums[c.purpose] ?? 0) + c.prompt_tokens + c.completion_tokens;
  return Object.entries(sums).map(([p, n]) => `${p} ${compact(n)}`).join(' · ');
});
const kinds = computed(() => [...new Set((detail.value?.events ?? []).map((e) => e.kind))].sort());
const events = computed(() => (detail.value?.events ?? []).filter((e) => kind.value === 'all' || e.kind === kind.value));
const summarise = (payload) => JSON.stringify(payload);
</script>

<template>
  <PageContainer>
    <PageHeader
      :icon="NAV.traces.icon"
      :title="run ? `Run ${shortId(run.run_id)}` : 'Run'"
      :subtitle="run ? `${run.agent_name} · ${run.project} · ${clock(run.started_at)}` : ''"
      back="/traces"
    >
      <template #secondary>
        <Button v-if="run" variant="outline" @click="navigate(`/chats/${run.chat_id}`)">Chat {{ shortId(run.chat_id) }}</Button>
      </template>
      <template #primary>
        <Button v-if="detail?.active" variant="warning" @click="cancelOpen = true">Cancel run</Button>
      </template>
    </PageHeader>

    <div v-if="!detail" class="space-y-4">
      <Skeleton class="h-24 rounded-xl" />
      <Skeleton class="h-64 rounded-xl" />
    </div>
    <div v-else class="space-y-6">
      <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <Card>
          <CardContent>
            <p class="text-xs text-muted-foreground">Status</p>
            <p class="mt-2"><Badge :variant="statusVariant(run.status)">{{ statusLabel(run.status) }}</Badge></p>
            <p v-if="run.complexity" class="mt-2 text-xs text-muted-foreground">{{ run.complexity }}</p>
          </CardContent>
        </Card>
        <StatTile label="Duration" :value="duration(elapsed)" />
        <StatTile label="Tokens" :value="compact(run.prompt_tokens + run.completion_tokens)" :hint="byPurpose" />
        <StatTile label="Tokens/s" :value="throughput" />
      </div>

      <p v-if="run.error" class="text-sm text-destructive-text">{{ run.error_code }}: {{ run.error }}</p>

      <Card v-if="run.plan">
        <CardContent>
          <h2 class="mb-1 font-semibold">Plan</h2>
          <p class="text-sm">
            <Badge variant="outline">{{ run.plan.complexity }}</Badge>
            <Badge :variant="run.plan.confidence === 'low' ? 'warning' : 'outline'" class="ml-1">confidence {{ run.plan.confidence }}</Badge>
          </p>
          <p class="mt-2 text-muted-foreground">{{ run.plan.reasoning }}</p>
          <ul class="mt-2 space-y-1 text-xs">
            <li v-for="a in run.plan.agents" :key="a.step">
              {{ a.step }} · {{ a.role }}
              <template v-if="a.solver_purpose">
                <Badge variant="outline" class="ml-1">{{ a.solver_purpose }}</Badge>
                <Badge variant="outline" class="ml-1">{{ a.solver_complexity }} complexity</Badge>
              </template>
            </li>
          </ul>
          <Button variant="ghost" size="sm" class="mt-2" @click="showRaw = !showRaw">{{ showRaw ? 'Hide' : 'Show' }} raw JSON</Button>
          <pre v-if="showRaw" class="mt-2 max-h-80 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs">{{ JSON.stringify(run.plan, null, 2) }}</pre>
        </CardContent>
      </Card>

      <Card v-if="detail.agents.length > 1">
        <CardContent>
          <h2 class="mb-3 font-semibold">Agents</h2>
          <PlanGraph :agents="detail.agents" />
        </CardContent>
      </Card>

      <Card>
        <CardContent>
          <h2 class="mb-3 font-semibold">Timeline</h2>
          <Waterfall :detail="detail" :selected="span?.id" @select="(row) => (span = span?.id === row.id ? null : row)" />
          <div v-if="span" class="mt-4 space-y-3 border-t pt-4">
            <h3 class="text-sm font-medium">{{ span.name }}</h3>
            <p v-if="span.agent?.error" class="text-sm text-destructive-text">{{ span.agent.error }}</p>
            <pre v-if="span.agent?.output" class="max-h-64 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs whitespace-pre-wrap">{{ span.agent.output }}</pre>
            <div class="flex flex-wrap gap-2">
              <Button v-for="(c, i) in span.calls" :key="c.id" variant="outline" size="sm" @click="call = c">Call {{ i + 1 }} · {{ c.model }}</Button>
            </div>
            <ul class="space-y-1">
              <li v-for="e in span.events.filter((e) => e.kind.startsWith('decision.') || e.kind.startsWith('tool.'))" :key="e.id" class="font-mono text-xs">
                <span class="text-muted-foreground">{{ e.kind }}</span> {{ JSON.stringify(e.payload).slice(0, 200) }}
              </li>
            </ul>
          </div>
        </CardContent>
      </Card>

      <Card v-if="detail.llm_calls.length" class="py-0">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Purpose</TableHead>
              <TableHead>Provider</TableHead>
              <TableHead>Model</TableHead>
              <TableHead class="text-right">Tokens</TableHead>
              <TableHead class="text-right">Time</TableHead>
              <TableHead>Status</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow v-for="c in detail.llm_calls" :key="c.id" class="cursor-pointer" tabindex="0" @click="call = c" @keydown.enter="call = c">
              <TableCell>{{ c.purpose }}</TableCell>
              <TableCell>{{ c.provider }}</TableCell>
              <TableCell class="font-mono text-xs">{{ c.model }}</TableCell>
              <TableCell class="text-right">{{ compact(c.prompt_tokens + c.completion_tokens) }}</TableCell>
              <TableCell class="text-right">{{ duration(c.latency_ms) }}</TableCell>
              <TableCell><Badge :variant="statusVariant(c.status)">{{ c.status }}</Badge></TableCell>
            </TableRow>
          </TableBody>
        </Table>
      </Card>

      <Card>
        <CardContent>
          <div class="mb-3 flex items-center justify-between gap-3">
            <h2 class="font-semibold">Event log</h2>
            <Select v-model="kind">
              <SelectTrigger class="w-56"><SelectValue /></SelectTrigger>
              <SelectContent>
                <SelectItem value="all">All events</SelectItem>
                <SelectItem v-for="k in kinds" :key="k" :value="k">{{ k }}</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <details v-for="e in events" :key="e.id" class="border-b py-1.5 last:border-b-0" :class="e.kind.startsWith('decision.') ? 'bg-accent' : ''">
            <summary class="flex cursor-pointer items-baseline gap-3 px-1">
              <span class="w-20 shrink-0 text-xs text-muted-foreground">{{ clock(e.ts) }}</span>
              <span class="w-52 shrink-0 font-mono text-xs" :class="e.kind === 'error' ? 'text-destructive-text' : ''">{{ e.kind }}</span>
              <span class="min-w-0 truncate text-xs text-muted-foreground">{{ summarise(e.payload) }}</span>
            </summary>
            <pre class="mt-2 max-h-80 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs whitespace-pre-wrap">{{ JSON.stringify(e.payload, null, 2) }}</pre>
          </details>
        </CardContent>
      </Card>

      <ConfirmDialog v-model:open="cancelOpen" title="Cancel this run?" text="Running agents are stopped; there will be no summary." action="Cancel run" variant="warning" @confirm="cancelRun" />
      <CallPanel :call="call" :events="detail.events" :tools="detail.tool_calls" @close="call = null" />
    </div>
  </PageContainer>
</template>
