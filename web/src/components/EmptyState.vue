<!-- @ai-purpose: "Nothing exists yet" card (guideline §6): icon, heading, one line, optional action. -->
<script setup>
import { Card, CardContent } from '@/components/ui/card';

defineProps({
  icon: { type: [Object, Function], required: true },
  title: { type: String, required: true },
  text: { type: String, default: '' },
});
</script>

<template>
  <Card>
    <CardContent class="p-10 text-center">
      <component :is="icon" :size="32" weight="bold" class="mx-auto mb-3 text-muted-foreground" />
      <p class="font-semibold">{{ title }}</p>
      <p v-if="text" class="mt-1 text-sm text-muted-foreground">{{ text }}</p>
      <div v-if="$slots.default" class="mt-4 flex justify-center gap-2"><slot /></div>
    </CardContent>
  </Card>
</template>
