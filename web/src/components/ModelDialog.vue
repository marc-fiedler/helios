<!--
  @ai-purpose: Add a model or edit one (censored / enabled flags). A new model is picked from the
    provider's own list; typing an id stays possible for long lists, unlisted ids and failures.
-->
<script setup>
import { computed, reactive, ref, watch } from 'vue';
import { toast } from 'vue-sonner';
import SpecialisationPicker from '@/components/SpecialisationPicker.vue';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { Skeleton } from '@/components/ui/skeleton';
import { Switch } from '@/components/ui/switch';
import { api } from '@/lib/api';
import { defaultSpecialisation, isComplete } from '@/lib/specialisations';

const props = defineProps({
  open: { type: Boolean, default: false },
  providerId: { type: String, required: true },
  model: { type: Object, default: null },
  listing: { type: Boolean, default: false },
});
const emit = defineEmits(['update:open', 'saved']);

const form = reactive({
  model_id: '',
  display_name: '',
  censored: true,
  enabled: true,
  context_window: '',
  ...defaultSpecialisation(),
});
const saving = ref(false);

// Longer lists are unusable as a dropdown: those are typed, with suggestions.
const DROPDOWN_LIMIT = 50;
const OTHER = '__other__';
const found = ref([]);
const loading = ref(false);
const listError = ref('');
const choice = ref('');
const dropdown = computed(() => found.value.length > 0 && found.value.length <= DROPDOWN_LIMIT);
const picked = computed(() => found.value.find((f) => f.model_id === form.model_id));
let request = 0;

async function discover() {
  const current = ++request;
  found.value = [];
  listError.value = '';
  loading.value = props.listing;
  if (!props.listing) return;
  try {
    const models = await api.discoverModels(props.providerId);
    if (current === request) found.value = models;
  } catch (e) {
    if (current === request) listError.value = e.message;
  } finally {
    if (current === request) loading.value = false;
  }
}

function pick(value) {
  choice.value = value;
  form.model_id = value === OTHER ? '' : value;
  form.context_window = picked.value?.context_window ?? '';
}

watch(
  () => props.open,
  (open) => {
    if (!open) return;
    const m = props.model;
    Object.assign(form, {
      model_id: m?.model_id ?? '',
      display_name: m?.display_name ?? '',
      censored: m?.censored ?? true,
      enabled: m?.enabled ?? true,
      context_window: m?.context_window ?? '',
      ...(m ? { purposes: [...m.purposes], complexities: [...m.complexities] } : defaultSpecialisation()),
    });
    choice.value = '';
    if (!m) discover();
  },
);

async function save() {
  if (!props.model && !form.model_id) {
    toast.error('Choose a model');
    return;
  }
  saving.value = true;
  try {
    const body = {
      display_name: form.display_name || (!props.model && picked.value?.display_name) || null,
      censored: form.censored,
      enabled: form.enabled,
      context_window: form.context_window ? Number(form.context_window) : null,
      purposes: form.purposes,
      complexities: form.complexities,
    };
    if (props.model) await api.updateModel(props.providerId, props.model.id, body);
    else await api.addModel(props.providerId, { model_id: form.model_id, ...body });
    toast.success('Model saved');
    emit('saved');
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
    <DialogContent>
      <DialogHeader>
        <DialogTitle>{{ model ? 'Edit model' : 'Add model' }}</DialogTitle>
        <DialogDescription>{{ model ? model.model_id : 'The id is sent to the provider verbatim.' }}</DialogDescription>
      </DialogHeader>
      <form class="space-y-3" @submit.prevent="save">
        <div v-if="!model" class="space-y-1.5">
          <Label for="m-id">Model</Label>
          <Skeleton v-if="loading" class="h-9 rounded-lg" />
          <template v-else>
            <Select v-if="dropdown" :model-value="choice" @update:model-value="pick">
              <SelectTrigger class="w-full"><SelectValue placeholder="Choose a model" /></SelectTrigger>
              <SelectContent>
                <SelectItem v-for="f in found" :key="f.model_id" :value="f.model_id" :disabled="f.added">
                  {{ f.display_name }}
                  <span class="font-mono text-xs text-muted-foreground">{{ f.model_id }}</span>
                  <span v-if="f.added" class="text-xs text-muted-foreground">(added)</span>
                </SelectItem>
                <SelectItem :value="OTHER">Other id…</SelectItem>
              </SelectContent>
            </Select>
            <template v-if="!dropdown || choice === OTHER">
              <Input id="m-id" v-model="form.model_id" list="model-suggestions" placeholder="e.g. meta-llama/Llama-3.3-70B-Instruct" required />
              <datalist id="model-suggestions"><option v-for="f in found" :key="f.model_id" :value="f.model_id" /></datalist>
            </template>
            <p v-if="listError" class="text-xs text-destructive-text">Could not list models: {{ listError }}</p>
          </template>
        </div>
        <div class="space-y-1.5">
          <Label for="m-name">Display name</Label>
          <Input id="m-name" v-model="form.display_name" :placeholder="picked?.display_name ?? form.model_id" />
        </div>
        <div class="space-y-1.5">
          <Label for="m-ctx">Context window (tokens)</Label>
          <Input id="m-ctx" v-model="form.context_window" type="number" min="1" placeholder="e.g. 128000" />
        </div>
        <SpecialisationPicker v-model:purposes="form.purposes" v-model:complexities="form.complexities" />
        <label class="flex items-center gap-2 text-sm"><Switch v-model="form.censored" /> Censored (applies safety refusals)</label>
        <label class="flex items-center gap-2 text-sm"><Switch v-model="form.enabled" /> Active (off = suspended)</label>
        <DialogFooter>
          <Button type="button" variant="outline" @click="emit('update:open', false)">Cancel</Button>
          <Button type="submit" :disabled="saving || (!model && loading) || !isComplete(form)">Save</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
