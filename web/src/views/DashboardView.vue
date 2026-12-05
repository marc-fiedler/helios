<!-- @ai-purpose: Usage at a glance: four tiles, three single-series charts, top lists, outcomes. -->
<script setup>
import { computed, onMounted, ref, watch } from 'vue';
import { PhArrowClockwise } from '@phosphor-icons/vue';
import { toast } from 'vue-sonner';
import BarChart from '@/components/charts/BarChart.vue';
import EmptyState from '@/components/EmptyState.vue';
import PageContainer from '@/components/PageContainer.vue';
import PageHeader from '@/components/PageHeader.vue';
import StatTile from '@/components/StatTile.vue';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Skeleton } from '@/components/ui/skeleton';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { api } from '@/lib/api';
import { compact, duration, statusLabel, statusVariant } from '@/lib/format';
import { NAV } from '@/nav';

const range = ref('7d');
const stats = ref(null);
const loading = ref(false);

async function load() {
  loading.value = true;
  try {
    stats.value = await api.stats(range.value);
  } catch (e) {
    toast.error(e.message);
  } finally {
    loading.value = false;
  }
}
onMounted(load);
watch(range, load);

const label = (start) =>
  new Date(start).toLocaleString('en-GB', range.value === '24h' ? { hour: '2-digit', minute: '2-digit' } : { day: '2-digit', month: 'short' });
const series = (key) => stats.value.series.map((b) => ({ label: b.start, value: Math.round(b[key] ?? 0) }));
const percent = (v) => `${Math.round(v * 100)} %`;
const empty = computed(() => stats.value && !stats.value.runs && !stats.value.requests && !stats.value.active_runs);

const charts = [
  { key: 'requests', title: 'Requests', color: 'var(--primary)', unit: 'requests' },
  { key: 'tokens', title: 'Tokens', color: 'var(--flare)', unit: 'tokens' },
  { key: 'tokens_per_sec', title: 'Tokens per second', color: 'var(--halo)', unit: 'tok/s' },
];
const tops = computed(() => [
  { title: 'Top Agents', rows: stats.value.top_agents, first: 'Agent', count: 'Runs' },
  { title: 'Top models', rows: stats.value.top_models, first: 'Model', count: 'Calls' },
  { title: 'MCP tools', rows: stats.value.top_tools, first: 'Tool', count: 'Calls' },
]);
</script>

<template>
  <PageContainer>
    <PageHeader :icon="NAV.dashboard.icon" :title="NAV.dashboard.label" subtitle="Usage, models and agents at a glance.">
      <template #secondary>
        <Select v-model="range">
          <SelectTrigger class="w-36"><SelectValue /></SelectTrigger>
          <SelectContent>
            <SelectItem value="24h">Last 24 h</SelectItem>
            <SelectItem value="7d">Last 7 days</SelectItem>
            <SelectItem value="30d">Last 30 days</SelectItem>
          </SelectContent>
        </Select>
      </template>
      <template #primary>
        <Button variant="outline" :disabled="loading" @click="load"><PhArrowClockwise weight="bold" /> Refresh</Button>
      </template>
    </PageHeader>

    <div v-if="!stats" class="space-y-6">
      <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4"><Skeleton v-for="i in 4" :key="i" class="h-24 rounded-xl" /></div>
      <div class="grid gap-4 lg:grid-cols-3"><Skeleton v-for="i in 3" :key="i" class="h-40 rounded-xl" /></div>
    </div>
    <EmptyState v-else-if="empty" :icon="NAV.dashboard.icon" title="No activity yet" text="Requests show up here once clients start chatting." />
    <div v-else class="space-y-6">
      <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <StatTile label="Requests" :value="compact(stats.requests)" :hint="`${compact(stats.runs)} runs`" />
        <StatTile label="Tokens" :value="compact(stats.tokens)" />
        <StatTile label="Avg. tokens/s" :value="stats.avg_tokens_per_sec?.toFixed(1) ?? '–'" :hint="`p95 ${stats.p95_tokens_per_sec?.toFixed(1) ?? '–'}`" />
        <StatTile label="Active runs" :value="stats.active_runs" />
      </div>

      <div class="grid gap-4 lg:grid-cols-3">
        <Card v-for="chart in charts" :key="chart.key">
          <CardContent>
            <h2 class="mb-3 font-semibold">{{ chart.title }}</h2>
            <BarChart :points="series(chart.key)" :color="chart.color" :unit="chart.unit" :format-label="label" />
          </CardContent>
        </Card>
      </div>

      <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <StatTile label="Run duration p50" :value="duration(stats.run_duration_p50_ms)" :hint="`p95 ${duration(stats.run_duration_p95_ms)}`" />
        <StatTile label="First token p50" :value="duration(stats.first_token_p50_ms)" :hint="`p95 ${duration(stats.first_token_p95_ms)}`" />
        <StatTile label="Plans repaired" :value="percent(stats.plan_quality.repair_rate)" :hint="`${percent(stats.plan_quality.invalid_rate)} invalid`" />
        <StatTile label="Low confidence" :value="percent(stats.plan_quality.low_confidence_share)" :hint="`${stats.plan_quality.planned} planned`" />
      </div>

      <Card>
        <CardContent>
          <h2 class="mb-3 font-semibold">Run outcomes</h2>
          <div class="flex flex-wrap items-center gap-2">
            <Badge v-for="s in stats.runs_by_status" :key="s.name" :variant="statusVariant(s.name)">{{ statusLabel(s.name) }} · {{ s.count }}</Badge>
            <Badge v-for="s in stats.runs_by_complexity" :key="s.name" variant="outline">{{ s.name }} · {{ s.count }}</Badge>
          </div>
          <p v-if="stats.tokens_by_purpose.length" class="mt-3 text-xs text-muted-foreground">
            Tokens by purpose: {{ stats.tokens_by_purpose.map((p) => `${p.name} ${compact(p.count)}`).join(' · ') }}
          </p>
        </CardContent>
      </Card>

      <template v-for="top in tops" :key="top.title">
        <div v-if="top.rows.length">
          <h2 class="mb-2 text-sm font-semibold">{{ top.title }}</h2>
          <Card class="py-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{{ top.first }}</TableHead>
                  <TableHead class="w-24 text-right">{{ top.count }}</TableHead>
                  <TableHead class="w-24 text-right">Tokens</TableHead>
                  <TableHead class="w-24 text-right">Errors</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                <TableRow v-for="r in top.rows" :key="r.name">
                  <TableCell class="max-w-96 truncate">{{ r.name }}</TableCell>
                  <TableCell class="text-right">{{ compact(r.calls) }}</TableCell>
                  <TableCell class="text-right">{{ r.tokens ? compact(r.tokens) : '–' }}</TableCell>
                  <TableCell class="text-right" :class="r.errors ? 'text-destructive-text' : ''">{{ r.errors }}</TableCell>
                </TableRow>
              </TableBody>
            </Table>
          </Card>
        </div>
      </template>
    </div>
  </PageContainer>
</template>
