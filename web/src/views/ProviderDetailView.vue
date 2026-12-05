<!-- @ai-purpose: One provider: settings summary, models table, destructive delete. -->
<script setup>
import { computed, onMounted, ref } from 'vue';
import { PhDownloadSimple, PhPause, PhPencilSimple, PhPlay, PhPlugsConnected, PhPlus, PhTrash } from '@phosphor-icons/vue';
import { toast } from 'vue-sonner';
import ConfirmDialog from '@/components/ConfirmDialog.vue';
import DiscoverDialog from '@/components/DiscoverDialog.vue';
import ModelDialog from '@/components/ModelDialog.vue';
import PageContainer from '@/components/PageContainer.vue';
import PageHeader from '@/components/PageHeader.vue';
import BarChart from '@/components/charts/BarChart.vue';
import QuotaBars from '@/components/QuotaBars.vue';
import StatTile from '@/components/StatTile.vue';
import ProviderDialog from '@/components/ProviderDialog.vue';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Skeleton } from '@/components/ui/skeleton';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { api } from '@/lib/api';
import { clock, compact, duration, rate, statusVariant } from '@/lib/format';
import { navigate, setCrumb } from '@/lib/router';
import { NAV } from '@/nav';

const props = defineProps({ id: { type: String, required: true } });

const provider = ref(null);
const kinds = ref([]);
const editing = ref(false);
const modelOpen = ref(false);
const modelTarget = ref(null);
const deleteOpen = ref(false);
const removeOpen = ref(false);
const removeTarget = ref(null);
const discoverOpen = ref(false);
const testing = ref(false);
const stats = ref(null);

async function loadStats() {
  try {
    stats.value = await api.providerDetailStats(props.id);
  } catch (e) {
    toast.error(e.message);
  }
}

const descriptor = computed(() => kinds.value.find((k) => k.kind === provider.value?.kind));

async function load() {
  try {
    [provider.value, kinds.value] = await Promise.all([api.provider(props.id), api.providerKinds()]);
    setCrumb(provider.value.name);
  } catch (e) {
    toast.error(e.message);
  }
}
onMounted(() => {
  load();
  loadStats();
});

async function test() {
  testing.value = true;
  try {
    const report = await api.testProvider(props.id);
    toast.success(`Connected in ${report.latency_ms} ms — ${report.detail}`);
  } catch (e) {
    toast.error(e.message);
  } finally {
    testing.value = false;
  }
}

function openModel(model) {
  modelTarget.value = model;
  modelOpen.value = true;
}

async function toggleSuspended(model) {
  try {
    await api.updateModel(props.id, model.id, { enabled: !model.enabled });
    toast.success(model.enabled ? 'Model suspended' : 'Model resumed');
    await load();
  } catch (e) {
    toast.error(e.message);
  }
}

function askRemove(model) {
  removeTarget.value = model;
  removeOpen.value = true;
}

async function removeModel() {
  try {
    await api.removeModel(props.id, removeTarget.value.id);
    toast.success('Model removed');
    await load();
  } catch (e) {
    toast.error(e.message);
  }
}

async function remove() {
  try {
    await api.deleteProvider(props.id);
    toast.success('Provider deleted');
    navigate('/providers');
  } catch (e) {
    toast.error(e.message);
  }
}
</script>

<template>
  <PageContainer :island="true">
    <PageHeader :icon="NAV.providers.icon" :title="provider?.name ?? 'Provider'" :subtitle="descriptor?.label ?? ''" back="/providers">
      <template #secondary>
        <Button variant="outline" :disabled="!provider || testing" @click="test"><PhPlugsConnected weight="bold" /> Test connection</Button>
        <Button v-if="descriptor?.capabilities.model_listing" variant="outline" @click="discoverOpen = true"><PhDownloadSimple weight="bold" /> Discover models</Button>
        <Button variant="outline" :disabled="!provider" @click="editing = true"><PhPencilSimple weight="bold" /> Edit</Button>
      </template>
      <template #primary>
        <Button :disabled="!provider" @click="openModel(null)"><PhPlus weight="bold" /> Add model</Button>
      </template>
    </PageHeader>

    <div v-if="!provider" class="space-y-4">
      <Skeleton class="h-24 rounded-xl" />
      <Skeleton class="h-40 rounded-xl" />
    </div>
    <template v-else>
      <Card class="mb-6">
        <CardContent>
          <h2 class="mb-3 font-semibold">Settings</h2>
          <dl class="grid gap-3 sm:grid-cols-2">
            <div>
              <dt class="text-xs text-muted-foreground">State</dt>
              <dd><Badge :variant="provider.enabled ? 'success' : 'warning'">{{ provider.enabled ? 'enabled' : 'disabled' }}</Badge></dd>
            </div>
            <div v-for="(value, key) in provider.config" :key="key">
              <dt class="text-xs text-muted-foreground">{{ key }}</dt>
              <dd class="truncate font-mono text-xs">{{ value }}</dd>
            </div>
            <div v-for="(value, key) in provider.credentials" :key="key">
              <dt class="text-xs text-muted-foreground">{{ key }}</dt>
              <dd class="font-mono text-xs">{{ value.set ? value.hint : 'not set' }}</dd>
            </div>
          </dl>
        </CardContent>
      </Card>

      <Card v-if="!provider.models.length">
        <CardContent class="p-10 text-center">
          <p class="font-semibold">No models yet</p>
          <p class="mt-1 text-sm text-muted-foreground">Add the models Helios may call on this provider.</p>
        </CardContent>
      </Card>
      <Card v-else class="py-0">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Name</TableHead>
              <TableHead>Model id</TableHead>
              <TableHead>Purpose</TableHead>
              <TableHead>Complexity</TableHead>
              <TableHead>Flags</TableHead>
              <TableHead class="w-32 text-right">Actions</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            <TableRow v-for="m in provider.models" :key="m.id">
              <TableCell class="font-medium">{{ m.display_name }}</TableCell>
              <TableCell class="font-mono text-xs">{{ m.model_id }}</TableCell>
              <TableCell>
                <div class="flex flex-wrap gap-1.5">
                  <Badge v-for="p in m.purposes" :key="p" variant="outline">{{ p }}</Badge>
                </div>
              </TableCell>
              <TableCell>
                <div class="flex flex-wrap gap-1.5">
                  <Badge v-for="c in m.complexities" :key="c" variant="outline">{{ c }}</Badge>
                </div>
              </TableCell>
              <TableCell>
                <div class="flex gap-1.5">
                  <Badge :variant="m.censored ? 'outline' : 'accent'">{{ m.censored ? 'censored' : 'uncensored' }}</Badge>
                  <Badge v-if="!m.enabled" variant="warning">suspended</Badge>
                </div>
              </TableCell>
              <TableCell class="text-right">
                <Button variant="ghost" size="icon-xs" title="Edit" @click="openModel(m)"><PhPencilSimple :size="13" weight="bold" /></Button>
                <Button variant="ghost" size="icon-xs" :title="m.enabled ? 'Suspend' : 'Resume'" @click="toggleSuspended(m)">
                  <component :is="m.enabled ? PhPause : PhPlay" :size="13" weight="bold" />
                </Button>
                <Button variant="ghost" size="icon-xs" title="Remove" class="text-destructive-text" @click="askRemove(m)"><PhTrash :size="13" weight="bold" /></Button>
              </TableCell>
            </TableRow>
          </TableBody>
        </Table>
      </Card>

      <div v-if="stats" class="mt-6 space-y-6">
        <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
          <StatTile label="Calls 24 h" :value="compact(stats.usage.calls_24h)" :hint="`${stats.usage.errors_24h} errors`" />
          <StatTile label="Tokens 24 h" :value="compact(stats.usage.tokens_24h)" :hint="`${compact(stats.usage.tokens_7d)} in 7 days`" />
          <StatTile label="Tokens/s (7 d)" :value="rate(stats.usage.avg_tokens_per_sec)" :hint="`p95 ${rate(stats.usage.p95_tokens_per_sec)}`" />
          <StatTile label="Time to first token" :value="duration(stats.usage.avg_ttft_ms)" :hint="stats.usage.last_used ? `last used ${clock(stats.usage.last_used)}` : 'never used'" />
        </div>
        <Card v-if="stats.quota_kind !== 'none'">
          <CardContent>
            <h2 class="mb-3 font-semibold">Quota</h2>
            <QuotaBars :summary="stats" />
          </CardContent>
        </Card>
        <Card>
          <CardContent>
            <h2 class="mb-3 font-semibold">Tokens per day (14 days)</h2>
            <BarChart :points="stats.tokens_per_day.map((d) => ({ label: d.day, value: d.tokens }))" color="var(--flare)" unit="tokens" />
          </CardContent>
        </Card>
        <p v-if="stats.last_error" class="text-sm text-destructive-text">Last error ({{ clock(stats.last_error.at) }}): {{ stats.last_error.message }}</p>
        <Card v-if="stats.recent_calls.length" class="py-0">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Started</TableHead>
                <TableHead>Purpose</TableHead>
                <TableHead>Model</TableHead>
                <TableHead class="text-right">Tokens</TableHead>
                <TableHead class="text-right">Time</TableHead>
                <TableHead>Status</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              <TableRow v-for="c in stats.recent_calls" :key="c.id">
                <TableCell class="text-xs text-muted-foreground">{{ clock(c.started_at) }}</TableCell>
                <TableCell>{{ c.purpose }}</TableCell>
                <TableCell class="font-mono text-xs">{{ c.model }}</TableCell>
                <TableCell class="text-right">{{ compact(c.prompt_tokens + c.completion_tokens) }}</TableCell>
                <TableCell class="text-right">{{ duration(c.latency_ms) }}</TableCell>
                <TableCell><Badge :variant="statusVariant(c.status)">{{ c.status }}</Badge></TableCell>
              </TableRow>
            </TableBody>
          </Table>
        </Card>
      </div>

      <div class="fixed bottom-14 left-1/2 z-40 -translate-x-1/2">
        <div class="flex items-center gap-2 rounded-xl bg-card px-3 py-2 shadow-[0_8px_32px_-12px_rgba(0,0,0,0.6)] ring-1 ring-foreground/10 backdrop-blur-2xl backdrop-saturate-150">
          <Button variant="destructive" @click="deleteOpen = true"><PhTrash weight="bold" /> Delete provider</Button>
        </div>
      </div>

      <ProviderDialog v-model:open="editing" :kinds="kinds" :provider="provider" @saved="load" />
      <DiscoverDialog v-model:open="discoverOpen" :provider-id="id" @saved="load" />
      <ModelDialog v-model:open="modelOpen" :provider-id="id" :model="modelTarget" :listing="descriptor?.capabilities.model_listing" @saved="load" />
      <ConfirmDialog v-model:open="removeOpen" title="Remove model?" :text="`${removeTarget?.display_name} will no longer be selectable.`" action="Remove" @confirm="removeModel" />
      <ConfirmDialog v-model:open="deleteOpen" title="Delete provider?" :text="`${provider.name}, its models and credentials are deleted. This cannot be undone.`" @confirm="remove" />
    </template>
  </PageContainer>
</template>
