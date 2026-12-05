<!--
  @ai-purpose: Provider select → model select (v-model is the model row id; '' = none).
-->
<script setup>
import { computed, ref, watch } from 'vue';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';

const NONE = '__none__';

const props = defineProps({
  modelValue: { type: String, default: '' },
  providers: { type: Array, required: true },
  /** Which models may be picked. */
  filter: { type: Function, default: () => true },
  /** Label of the "no model" entry; empty = a model is required. */
  none: { type: String, default: '' },
});
const emit = defineEmits(['update:modelValue']);

const usable = (m) => m.enabled && props.filter(m);
const options = computed(() => props.providers.filter((p) => p.enabled && p.models.some(usable)));
const providerId = ref('');
const models = computed(() => options.value.find((p) => p.id === providerId.value)?.models.filter(usable) ?? []);

watch(
  () => [props.modelValue, props.providers],
  () => {
    if (!props.modelValue) return;
    const owner = props.providers.find((p) => p.models.some((m) => m.id === props.modelValue));
    if (owner) providerId.value = owner.id;
  },
  { immediate: true },
);

function pickProvider(id) {
  if (id === NONE) {
    providerId.value = '';
    emit('update:modelValue', '');
    return;
  }
  providerId.value = id;
  emit('update:modelValue', '');
}
</script>

<template>
  <div class="grid gap-3 sm:grid-cols-2">
    <Select :model-value="providerId || (none ? NONE : '')" @update:model-value="pickProvider">
      <SelectTrigger class="w-full"><SelectValue placeholder="Provider" /></SelectTrigger>
      <SelectContent>
        <SelectItem v-if="none" :value="NONE">{{ none }}</SelectItem>
        <SelectItem v-for="p in options" :key="p.id" :value="p.id">{{ p.name }}</SelectItem>
      </SelectContent>
    </Select>
    <Select :model-value="modelValue" :disabled="!providerId" @update:model-value="emit('update:modelValue', $event)">
      <SelectTrigger class="w-full"><SelectValue placeholder="Model" /></SelectTrigger>
      <SelectContent>
        <SelectItem v-for="m in models" :key="m.id" :value="m.id">{{ m.display_name }}</SelectItem>
      </SelectContent>
    </Select>
  </div>
</template>
