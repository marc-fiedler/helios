<!--
  @ai-purpose: A provider's quota: session / week usage with reset countdown, or credits.
  @ai-context: Stale snapshots are greyed with their age — old data is never presented as current.
-->
<script setup>
import { computed } from 'vue';

const props = defineProps({ summary: { type: Object, required: true } });

function until(value) {
  if (!value) return '';
  const minutes = Math.round((new Date(value) - Date.now()) / 60000);
  if (minutes <= 0) return 'reset due';
  if (minutes < 60) return `resets in ${minutes} min`;
  if (minutes < 48 * 60) return `resets in ${Math.round(minutes / 60)} h`;
  return `resets in ${Math.round(minutes / 1440)} d`;
}

function age(value) {
  const minutes = Math.max(0, Math.round((Date.now() - new Date(value)) / 60000));
  return minutes < 90 ? `${minutes} min old` : `${Math.round(minutes / 60)} h old`;
}

const quota = computed(() => props.summary.quota);
const windows = computed(() =>
  [
    ['Session', quota.value?.session_used_pct, quota.value?.session_resets_at],
    ['Week', quota.value?.weekly_used_pct, quota.value?.weekly_resets_at],
  ].filter(([, pct]) => pct !== null && pct !== undefined),
);
const colour = (pct) => (pct >= 100 ? 'var(--destructive)' : pct >= 80 ? 'var(--warning)' : 'var(--primary)');
</script>

<template>
  <div v-if="summary.quota_kind !== 'none'" class="space-y-2" :class="quota?.stale ? 'opacity-50' : ''">
    <template v-if="summary.quota_kind === 'credits'">
      <p class="text-xs text-muted-foreground">Credits left: <span class="text-foreground">{{ quota?.credits_remaining ?? 'unknown' }}</span></p>
    </template>
    <p v-else-if="!windows.length" class="text-xs text-muted-foreground">Quota: unknown</p>
    <div v-for="[label, pct, resets] in windows" :key="label">
      <div class="flex justify-between text-xs">
        <span class="text-muted-foreground">{{ label }}</span>
        <span>{{ Math.round(pct) }} % <span class="text-muted-foreground">{{ until(resets) }}</span></span>
      </div>
      <div class="mt-1 h-1.5 overflow-hidden rounded-full bg-muted">
        <div class="h-full rounded-full" :style="{ width: `${Math.min(100, pct)}%`, background: colour(pct) }" />
      </div>
    </div>
    <p v-if="quota?.stale" class="text-xs text-muted-foreground">Stale: {{ age(quota.taken_at) }}</p>
  </div>
</template>
