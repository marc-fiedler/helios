<!-- @ai-purpose: One headline number. -->
<script setup>
import { Card, CardContent } from '@/components/ui/card';

defineProps({
  label: { type: String, required: true },
  value: { type: [String, Number], required: true },
  hint: { type: String, default: '' },
});
</script>

<template>
  <Card>
    <CardContent>
      <p class="text-xs text-muted-foreground">{{ label }}</p>
      <p class="mt-1 truncate text-2xl font-bold">{{ value }}</p>
      <p v-if="hint" class="mt-1 text-xs text-muted-foreground">{{ hint }}</p>
    </CardContent>
  </Card>
</template>
