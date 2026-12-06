<!-- @ai-purpose: Run list with search and filters, newest first, "load more" cursor paging. -->
<script setup>
import { onMounted, reactive, ref, watch } from 'vue';
import { PhArrowClockwise, PhMagnifyingGlass, PhTrash, PhX } from '@phosphor-icons/vue';
import { toast } from 'vue-sonner';
import ConfirmDialog from '@/components/ConfirmDialog.vue';
import EmptyState from '@/components/EmptyState.vue';
import PageContainer from '@/components/PageContainer.vue';
import PageHeader from '@/components/PageHeader.vue';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Input } from '@/components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Skeleton } from '@/components/ui/skeleton';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { api } from '@/lib/api';
import { clock, compact, duration, shortId, statusLabel, statusVariant } from '@/lib/format';
import { navigate } from '@/lib/router';
import { NAV } from '@/nav';

const ANY = 'any';
const STATUSES = ['completed', 'completed_with_errors', 'failed', 'cancelled', 'interrupted', 'awaiting_client_tool'];
const RANGES = { '24h': 86400e3, '7d': 7 * 86400e3, '30d': 30 * 86400e3 };

const filters = reactive({ q: '', user_fp: '', project: '', agent: '', status: ANY, range: ANY });
const items = ref(null);
const cursor = ref(null);
const loading = ref(false);
const purgeOpen = ref(false);
const purging = ref(false);
let timer;
let sequence = 0;

function params(next) {
  return {
    q: filters.q,
    user_fp: filters.user_fp,
    project: filters.project,
    agent: filters.agent,
    status: filters.status === ANY ? '' : filters.status,
    from: filters.range === ANY ? '' : new Date(Date.now() - RANGES[filters.range]).toISOString(),
    cursor: next,
  };
}

async function load(more = false) {
  const mine = ++sequence;
  loading.value = true;
  try {
    const page = await api.traces(params(more ? cursor.value : ''));
    if (mine !== sequence) return; // a newer search is on its way
    items.value = more ? [...items.value, ...page.items] : page.items;
    cursor.value = page.next_cursor;
  } catch (e) {
    toast.error(e.message);
    items.value ??= [];
  } finally {
    if (mine === sequence) loading.value = false;
  }
}

async function purge() {
  purging.value = true;
  try {
    const result = await api.purgeTraces();
    const kept = result.runs_kept ? ` ${result.runs_kept} unfinished or undelivered kept.` : '';
    toast.success(`Purged ${result.runs_deleted} runs and ${result.events_deleted} events.${kept}`);
    await load();
  } catch (e) {
    toast.error(e.message);
  } finally {
    purging.value = false;
  }
}

watch(
  () => [filters.q, filters.user_fp, filters.project, filters.agent],
  () => {
    clearTimeout(timer);
    timer = setTimeout(load, 300);
  },
);
watch(() => [filters.status, filters.range], () => load());
onMounted(load);

const filtered = () => Object.values(params('')).some(Boolean);
</script>

<template>
  <PageContainer>
    <PageHeader :icon="NAV.traces.icon" :title="NAV.traces.label" subtitle="Every run, decision, tool call and token.">
      <template #secondary>
        <Button variant="destructive" :disabled="purging" @click="purgeOpen = true"><PhTrash weight="bold" /> Purge logs</Button>
      </template>
      <template #primary>
        <Button variant="outline" :disabled="loading" @click="load()"><PhArrowClockwise weight="bold" /> Refresh</Button>
      </template>
    </PageHeader>

    <div class="mb-4 flex flex-wrap items-center gap-2">
      <div class="relative">
        <PhMagnifyingGlass :size="14" weight="bold" class="absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground" />
        <Input v-model="filters.q" placeholder="Search runs" class="w-64 pr-7 pl-7" />
        <button v-if="filters.q" type="button" title="Clear search" class="absolute top-1/2 right-2 -translate-y-1/2 text-muted-foreground hover:text-foreground" @click="filters.q = ''">
          <PhX :size="14" weight="bold" />
        </button>
      </div>
      <Input v-model="filters.user_fp" placeholder="User fingerprint" class="w-40" />
      <Input v-model="filters.project" placeholder="Project" class="w-32" />
      <Input v-model="filters.agent" placeholder="Agent" class="w-40" />
      <Select v-model="filters.status">
        <SelectTrigger class="w-48"><SelectValue /></SelectTrigger>
        <SelectContent>
          <SelectItem :value="ANY">Any status</SelectItem>
          <SelectItem v-for="s in STATUSES" :key="s" :value="s">{{ statusLabel(s) }}</SelectItem>
        </SelectContent>
      </Select>
      <Select v-model="filters.range">
        <SelectTrigger class="w-36"><SelectValue /></SelectTrigger>
        <SelectContent>
          <SelectItem :value="ANY">All time</SelectItem>
          <SelectItem value="24h">Last 24 h</SelectItem>
          <SelectItem value="7d">Last 7 days</SelectItem>
          <SelectItem value="30d">Last 30 days</SelectItem>
        </SelectContent>
      </Select>
    </div>

    <div v-if="items === null" class="space-y-2"><Skeleton v-for="i in 6" :key="i" class="h-12 rounded-xl" /></div>
    <Card v-else-if="!items.length && filtered()">
      <CardContent class="p-10 text-center text-sm text-muted-foreground">No runs match these filters.</CardContent>
    </Card>
    <EmptyState v-else-if="!items.length" :icon="NAV.traces.icon" title="No runs yet" text="Each chat request appears here." />
    <template v-else>
      <Card class="py-0">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Started</TableHead>
              <TableHead>User</TableHead>
              <TableHead>Project</TableHead>
              <TableHead>Agent</TableHead>
              <TableHead>Complexity</TableHead>
              <TableHead class="text-right">Agents</TableHead>
              <TableHead class="text-right">Tokens</TableHead>
              <TableHead class="text-right">Time</TableHead>
              <TableHead>Status</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow v-for="r in items" :key="r.run_id" class="cursor-pointer" tabindex="0" @click="navigate(`/traces/${r.run_id}`)" @keydown.enter="navigate(`/traces/${r.run_id}`)">
              <TableCell class="text-xs text-muted-foreground">{{ clock(r.started_at) }}</TableCell>
              <TableCell class="font-mono text-xs" :title="r.user_fp">{{ shortId(r.user_fp) }}</TableCell>
              <TableCell>{{ r.project }}</TableCell>
              <TableCell class="max-w-48 truncate" :title="r.chat_title">{{ r.agent_name }}</TableCell>
              <TableCell>
                {{ r.complexity ?? '–' }}
                <Badge v-if="r.confidence === 'low'" variant="warning" class="ml-1">low confidence</Badge>
              </TableCell>
              <TableCell class="text-right">{{ r.agents }}</TableCell>
              <TableCell class="text-right">{{ compact(r.prompt_tokens + r.completion_tokens) }}</TableCell>
              <TableCell class="text-right">{{ duration(r.duration_ms) }}</TableCell>
              <TableCell><Badge :variant="statusVariant(r.status)">{{ statusLabel(r.status) }}</Badge></TableCell>
            </TableRow>
          </TableBody>
        </Table>
      </Card>
      <div v-if="cursor" class="mt-4 flex justify-center">
        <Button variant="outline" :disabled="loading" @click="load(true)">Load more</Button>
      </div>
    </template>
    <ConfirmDialog
      v-model:open="purgeOpen"
      title="Purge all logs and traces?"
      text="Every finished run is deleted with its model calls, tool calls and trace events, whatever the filters show. Dashboard and provider statistics start from zero. Conversations and their memory stay. This cannot be undone."
      action="Purge"
      @confirm="purge"
    />
  </PageContainer>
</template>
