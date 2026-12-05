<!--
  @ai-purpose: Create or edit a provider. The fields come from /api/v1/provider-kinds, so a new
    provider kind needs no SPA change. Secrets are write-only: when editing, an empty secret field
    keeps the stored value.
-->
<script setup>
import { computed, reactive, ref, watch } from 'vue';
import { toast } from 'vue-sonner';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Switch } from '@/components/ui/switch';
import { api } from '@/lib/api';

const props = defineProps({
  open: { type: Boolean, default: false },
  kinds: { type: Array, required: true },
  provider: { type: Object, default: null },
});
const emit = defineEmits(['update:open', 'saved']);

const form = reactive({ kind: 'huggingface', name: '', enabled: true, config: {}, credentials: {} });
const saving = ref(false);
const descriptor = computed(() => props.kinds.find((k) => k.kind === form.kind));

watch(
  () => props.open,
  (open) => {
    if (!open) return;
    const p = props.provider;
    form.kind = p?.kind ?? props.kinds[0]?.kind ?? 'huggingface';
    form.name = p?.name ?? '';
    form.enabled = p?.enabled ?? true;
    form.config = { ...(p?.config ?? {}) };
    form.credentials = {};
  },
);

function placeholder(field) {
  const stored = props.provider?.credentials?.[field.name];
  if (field.secret && stored?.set) return `${stored.hint} (leave empty to keep)`;
  return field.default ?? '';
}

async function save() {
  saving.value = true;
  try {
    // Only filled secrets are sent; omitted ones stay as stored.
    const credentials = Object.fromEntries(Object.entries(form.credentials).filter(([, v]) => v));
    const config = Object.fromEntries(Object.entries(form.config).filter(([, v]) => v));
    const body = { name: form.name, enabled: form.enabled, config, credentials };
    const saved = props.provider
      ? await api.updateProvider(props.provider.id, body)
      : await api.createProvider({ kind: form.kind, ...body });
    toast.success(`Provider ${saved.name} saved`);
    emit('saved', saved);
    emit('update:open', false);
  } catch (e) {
    toast.error(e.message);
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <Dialog :open="open" @update:open="emit('update:open', $event)">
    <DialogContent class="max-h-[85vh] overflow-y-auto sm:max-w-lg">
      <DialogHeader>
        <DialogTitle>{{ provider ? 'Edit provider' : 'Add provider' }}</DialogTitle>
        <DialogDescription>{{ descriptor?.description }}</DialogDescription>
      </DialogHeader>
      <form class="space-y-3" @submit.prevent="save">
        <div v-if="!provider" class="space-y-1.5">
          <Label>Kind</Label>
          <Select v-model="form.kind" @update:model-value="form.config = {}; form.credentials = {}">
            <SelectTrigger class="w-full"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectItem v-for="k in kinds" :key="k.kind" :value="k.kind">{{ k.label }}</SelectItem>
            </SelectContent>
          </Select>
        </div>
        <div class="space-y-1.5">
          <Label for="p-name">Name</Label>
          <Input id="p-name" v-model="form.name" placeholder="e.g. HF – team endpoint" required />
        </div>
        <div v-for="field in descriptor?.fields ?? []" :key="field.name" class="space-y-1.5">
          <Label :for="`p-${field.name}`">{{ field.label }}</Label>
          <Select v-if="field.options.length" :model-value="form.config[field.name] ?? field.default" @update:model-value="form.config[field.name] = $event">
            <SelectTrigger class="w-full"><SelectValue /></SelectTrigger>
            <SelectContent>
              <SelectItem v-for="o in field.options" :key="o" :value="o">{{ o === 'none' ? 'None' : o }}</SelectItem>
            </SelectContent>
          </Select>
          <Input
            v-else-if="field.secret"
            :id="`p-${field.name}`"
            v-model="form.credentials[field.name]"
            type="password"
            autocomplete="off"
            :placeholder="placeholder(field)"
          />
          <Input v-else :id="`p-${field.name}`" v-model="form.config[field.name]" :placeholder="placeholder(field)" />
          <p class="text-xs text-muted-foreground">{{ field.help }}</p>
        </div>
        <label class="flex items-center gap-2 text-sm">
          <Switch v-model="form.enabled" /> Enabled
        </label>
        <DialogFooter>
          <Button type="button" variant="outline" @click="emit('update:open', false)">Cancel</Button>
          <Button type="submit" :disabled="saving">Save</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
