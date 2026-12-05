<!-- @ai-purpose: A model's purposes and complexity levels, each a multiple choice. -->
<script setup>
import { Checkbox } from '@/components/ui/checkbox';
import { COMPLEXITIES, PURPOSES } from '@/lib/specialisations';

const purposes = defineModel('purposes', { type: Array, required: true });
const complexities = defineModel('complexities', { type: Array, required: true });

const toggled = (list, value, on) => (on ? [...list, value] : list.filter((v) => v !== value));
</script>

<template>
  <div class="space-y-3">
    <fieldset class="space-y-1.5">
      <legend class="text-sm font-medium">Purpose</legend>
      <div class="flex flex-wrap gap-x-4 gap-y-2 pt-1.5">
        <label v-for="p in PURPOSES" :key="p.value" class="flex items-center gap-2 text-sm">
          <Checkbox :model-value="purposes.includes(p.value)" @update:model-value="purposes = toggled(purposes, p.value, $event)" />
          {{ p.label }}
        </label>
      </div>
      <p v-if="!purposes.length" class="text-xs text-destructive-text">Choose at least one purpose.</p>
    </fieldset>
    <fieldset class="space-y-1.5">
      <legend class="text-sm font-medium">Task complexity</legend>
      <div class="flex flex-wrap gap-x-4 gap-y-2 pt-1.5">
        <label v-for="c in COMPLEXITIES" :key="c.value" class="flex items-center gap-2 text-sm">
          <Checkbox :model-value="complexities.includes(c.value)" @update:model-value="complexities = toggled(complexities, c.value, $event)" />
          {{ c.label }}
        </label>
      </div>
      <p v-if="!complexities.length" class="text-xs text-destructive-text">Choose at least one level.</p>
    </fieldset>
  </div>
</template>
