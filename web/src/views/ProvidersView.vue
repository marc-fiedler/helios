<!-- @ai-purpose: Providers page — one identity card per provider (guideline §16). -->
<script setup>
import { onMounted, ref } from 'vue';
import { PhPlus } from '@phosphor-icons/vue';
import { toast } from 'vue-sonner';
import EmptyState from '@/components/EmptyState.vue';
import PageContainer from '@/components/PageContainer.vue';
import PageHeader from '@/components/PageHeader.vue';
import ProviderDialog from '@/components/ProviderDialog.vue';
import QuotaBars from '@/components/QuotaBars.vue';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Skeleton } from '@/components/ui/skeleton';
import { accentFor } from '@/lib/accent';
import { api } from '@/lib/api';
import { compact } from '@/lib/format';
import { navigate } from '@/lib/router';
import { NAV } from '@/nav';

const providers = ref(null);
const kinds = ref([]);
const creating = ref(false);
const stats = ref({});

const kindLabel = (kind) => kinds.value.find((k) => k.kind === kind)?.label ?? kind;

async function load() {
  try {
    [providers.value, kinds.value] = await Promise.all([api.providers(), api.providerKinds()]);
  } catch (e) {
    toast.error(e.message);
    providers.value = [];
  }
  try {
    // Cards work without numbers, so a failure here only hides them.
    stats.value = Object.fromEntries((await api.providerStats()).map((s) => [s.provider_id, s]));
  } catch (e) {
    toast.error(e.message);
  }
}
onMounted(load);
</script>

<template>
  <PageContainer>
    <PageHeader :icon="NAV.providers.icon" :title="NAV.providers.label" subtitle="LLM providers and their models.">
      <template #primary>
        <Button @click="creating = true"><PhPlus weight="bold" /> Add provider</Button>
      </template>
    </PageHeader>

    <div v-if="providers === null" class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
      <Skeleton v-for="i in 3" :key="i" class="h-32 rounded-xl" />
    </div>
    <EmptyState v-else-if="!providers.length" :icon="NAV.providers.icon" title="No providers yet" text="Add a provider to give Helios a model to think with.">
      <Button variant="outline" @click="creating = true">Add provider</Button>
    </EmptyState>
    <div v-else class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
      <Card
        v-for="p in providers"
        :key="p.id"
        class="group relative cursor-pointer"
        tabindex="0"
        @click="navigate(`/providers/${p.id}`)"
        @keydown.enter="navigate(`/providers/${p.id}`)"
      >
        <div class="pointer-events-none absolute -top-10 -right-10 h-28 w-28 rounded-full opacity-[0.14] blur-3xl group-hover:opacity-25" :style="{ background: accentFor(p.id) }" />
        <div class="absolute inset-x-0 top-0 h-px opacity-60" :style="{ background: `linear-gradient(90deg, transparent, ${accentFor(p.id)}, transparent)` }" />
        <CardContent>
          <div class="flex items-center gap-3">
            <span class="grid size-9 shrink-0 place-items-center rounded-full font-semibold" :style="{ color: accentFor(p.id), background: `color-mix(in oklab, ${accentFor(p.id)} 18%, transparent)` }">
              {{ p.name.charAt(0).toUpperCase() }}
            </span>
            <div class="min-w-0">
              <p class="truncate font-semibold">{{ p.name }}</p>
              <p class="text-xs text-muted-foreground">{{ kindLabel(p.kind) }}</p>
            </div>
          </div>
          <div class="mt-3 flex flex-wrap gap-1.5">
            <Badge variant="outline">{{ p.models.length }} {{ p.models.length === 1 ? 'model' : 'models' }}</Badge>
            <Badge v-if="!p.enabled" variant="warning">disabled</Badge>
            <Badge v-if="p.models.some((m) => !m.censored)" variant="accent">uncensored available</Badge>
          </div>
          <template v-if="stats[p.id]">
            <dl class="mt-3 grid grid-cols-2 gap-2">
              <div><dt class="text-xs text-muted-foreground">Tokens 24 h</dt><dd class="font-semibold">{{ compact(stats[p.id].usage.tokens_24h) }}</dd></div>
              <div><dt class="text-xs text-muted-foreground">Tokens 7 d</dt><dd class="font-semibold">{{ compact(stats[p.id].usage.tokens_7d) }}</dd></div>
            </dl>
            <QuotaBars class="mt-3" :summary="stats[p.id]" />
          </template>
        </CardContent>
      </Card>
    </div>

    <ProviderDialog v-model:open="creating" :kinds="kinds" @saved="(p) => navigate(`/providers/${p.id}`)" />
  </PageContainer>
</template>
