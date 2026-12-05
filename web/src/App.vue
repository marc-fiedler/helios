<!--
  @ai-purpose: App shell — routes, breadcrumbs, page blur-fade, right-hand collapsible nav rail,
    footer and the one Toaster (same structure as Singularity's shell).
-->
<script setup>
import { computed, ref } from 'vue';
import { Toaster } from 'vue-sonner';
import Breadcrumbs from '@/components/Breadcrumbs.vue';
import { Button } from '@/components/ui/button';
import { Separator } from '@/components/ui/separator';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { auth } from '@/lib/api';
import { match, navigate, route } from '@/lib/router';
import { API_DOCS, NAV } from '@/nav';
import ChatView from '@/views/ChatView.vue';
import DashboardView from '@/views/DashboardView.vue';
import LoginView from '@/views/LoginView.vue';
import NotFoundView from '@/views/NotFoundView.vue';
import OrchestratorView from '@/views/OrchestratorView.vue';
import ProviderDetailView from '@/views/ProviderDetailView.vue';
import ProvidersView from '@/views/ProvidersView.vue';
import RunTraceView from '@/views/RunTraceView.vue';
import TracesView from '@/views/TracesView.vue';

const VERSION = '0.1.0';

const ROUTES = [
  { pattern: '/', view: DashboardView, nav: 'dashboard' },
  { pattern: '/providers', view: ProvidersView, nav: 'providers' },
  { pattern: '/providers/:id', view: ProviderDetailView, nav: 'providers', parent: true },
  { pattern: '/orchestrator', view: OrchestratorView, nav: 'orchestrator' },
  { pattern: '/traces', view: TracesView, nav: 'traces' },
  { pattern: '/traces/:runId', view: RunTraceView, nav: 'traces', parent: true },
  { pattern: '/chats/:chatId', view: ChatView, nav: 'traces', parent: true },
];

const current = computed(() => {
  for (const r of ROUTES) {
    const params = match(r.pattern, route.path);
    if (params) return { ...r, params };
  }
  return { view: NotFoundView, params: {} };
});

const crumbs = computed(() => {
  const { nav, parent } = current.value;
  if (!nav || !parent) return [];
  return [NAV[nav], { path: route.path, label: route.crumb || '…' }];
});

const expanded = ref(false);
const items = Object.entries(NAV).map(([key, item]) => ({ key, ...item }));
const isActive = (item) => current.value.nav === item.key;
</script>

<template>
  <Toaster position="top-center" theme="dark" rich-colors />
  <LoginView v-if="auth.required" />
  <div v-else class="relative flex min-h-screen">
    <main class="flex min-w-0 flex-1 flex-col">
      <div :class="['page-content', { 'page-entering': route.transitioning }]">
        <Breadcrumbs :items="crumbs" />
        <component :is="current.view" :key="route.path" v-bind="current.params" />
      </div>
      <footer class="sticky bottom-0 z-30 flex items-center justify-end gap-2 border-t border-border bg-card px-4 py-2.5 backdrop-blur-xl backdrop-saturate-150">
        <span class="text-xs text-muted-foreground">
          <span class="font-medium text-primary">Helios v{{ VERSION }}</span>
          <span class="mx-1.5">|</span>Powered by
          <a href="https://snakeNet.org/" target="_blank" rel="noopener noreferrer" class="underline-offset-2 hover:text-foreground hover:underline">snakeNet.org</a>
        </span>
      </footer>
    </main>

    <TooltipProvider :delay-duration="200">
      <aside
        class="sticky top-0 z-40 flex h-screen shrink-0 flex-col self-start overflow-hidden border-l border-border bg-card backdrop-blur-xl backdrop-saturate-150 transition-[width] duration-200 ease-in-out"
        :class="expanded ? 'w-56' : 'w-16'"
      >
        <button
          class="flex cursor-pointer items-center gap-2.5 border-b border-border px-4 py-4"
          :class="expanded ? 'justify-start' : 'justify-center'"
          :aria-label="expanded ? 'Collapse sidebar' : 'Expand sidebar'"
          :title="expanded ? 'Collapse sidebar' : 'Expand sidebar'"
          @click="expanded = !expanded"
        >
          <img src="/favicon.svg" alt="" width="24" height="24" class="shrink-0 rounded-md" />
          <span v-if="expanded" class="truncate text-sm font-bold">Helios</span>
        </button>

        <nav class="flex flex-1 flex-col gap-1 overflow-x-hidden px-2.5 py-3" aria-label="Main">
          <template v-for="item in items" :key="item.key">
            <Tooltip v-if="!expanded">
              <TooltipTrigger as-child>
                <Button variant="ghost" size="icon" class="w-full" :class="isActive(item) ? 'bg-accent text-accent-foreground' : ''" :aria-label="item.label" @click="navigate(item.path)">
                  <component :is="item.icon" :size="18" weight="bold" />
                </Button>
              </TooltipTrigger>
              <TooltipContent side="left">{{ item.label }}</TooltipContent>
            </Tooltip>
            <Button v-else variant="ghost" class="w-full justify-start gap-2.5" :class="isActive(item) ? 'bg-accent text-accent-foreground' : ''" @click="navigate(item.path)">
              <component :is="item.icon" :size="18" weight="bold" /> {{ item.label }}
            </Button>
          </template>
        </nav>

        <div class="flex flex-col gap-1 px-2.5 pb-3">
          <Separator class="mb-2" />
          <Tooltip v-if="!expanded">
            <TooltipTrigger as-child>
              <Button variant="ghost" size="icon" class="w-full" as="a" :href="API_DOCS.href" target="_blank" :aria-label="API_DOCS.label">
                <component :is="API_DOCS.icon" :size="18" weight="bold" />
              </Button>
            </TooltipTrigger>
            <TooltipContent side="left">{{ API_DOCS.label }}</TooltipContent>
          </Tooltip>
          <Button v-else variant="ghost" class="w-full justify-start gap-2.5" as="a" :href="API_DOCS.href" target="_blank">
            <component :is="API_DOCS.icon" :size="18" weight="bold" /> {{ API_DOCS.label }}
          </Button>
        </div>
      </aside>
    </TooltipProvider>
  </div>
</template>
