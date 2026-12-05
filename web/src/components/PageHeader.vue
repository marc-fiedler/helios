<!--
  @ai-purpose: The standard page header (guideline §2.2): optional back button, icon, title,
    subtitle, and right-aligned page actions (`secondary` then `primary`).
-->
<script setup>
import { PhArrowLeft } from '@phosphor-icons/vue';
import { Button } from '@/components/ui/button';
import { navigate } from '@/lib/router';

defineProps({
  title: { type: String, required: true },
  subtitle: { type: String, default: '' },
  icon: { type: [Object, Function], default: null },
  back: { type: String, default: '' },
});
</script>

<template>
  <header class="mb-6 flex items-center justify-between gap-4">
    <div class="flex min-w-0 items-center gap-2">
      <Button v-if="back" variant="ghost" size="icon" title="Back" @click="navigate(back)">
        <PhArrowLeft :size="16" weight="bold" />
      </Button>
      <component :is="icon" v-if="icon" :size="22" weight="bold" class="shrink-0" />
      <div class="min-w-0">
        <h1 class="truncate text-2xl font-bold">{{ title }}</h1>
        <p v-if="subtitle" class="mt-1 text-sm text-muted-foreground">{{ subtitle }}</p>
      </div>
    </div>
    <div class="flex shrink-0 items-center gap-2">
      <slot name="secondary" />
      <slot name="primary" />
    </div>
  </header>
</template>
