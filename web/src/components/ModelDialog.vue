<!-- @ai-purpose: Add a model by hand or edit one (censored / enabled flags). -->
<script setup>
import { reactive, ref, watch } from 'vue';
import { toast } from 'vue-sonner';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { api } from '@/lib/api';

const props = defineProps({
  open: { type: Boolean, default: false },
  providerId: { type: String, required: true },
  model: { type: Object, default: null },
  suggestions: { type: Array, default: () => [] },
});
const emit = defineEmits(['update:open', 'saved']);

const form = reactive({ model_id: '', display_name: '', censored: true, enabled: true, context_window: '' });
const saving = ref(false);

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
    });
  },
);

async function save() {
  saving.value = true;
  try {
    const body = {
      display_name: form.display_name || null,
      censored: form.censored,
      enabled: form.enabled,
      context_window: form.context_window ? Number(form.context_window) : null,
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
          <Label for="m-id">Model id</Label>
          <Input id="m-id" v-model="form.model_id" list="model-suggestions" placeholder="e.g. meta-llama/Llama-3.3-70B-Instruct" required />
          <datalist id="model-suggestions"><option v-for="s in suggestions" :key="s" :value="s" /></datalist>
        </div>
        <div class="space-y-1.5">
          <Label for="m-name">Display name</Label>
          <Input id="m-name" v-model="form.display_name" :placeholder="form.model_id" />
        </div>
        <div class="space-y-1.5">
          <Label for="m-ctx">Context window (tokens)</Label>
          <Input id="m-ctx" v-model="form.context_window" type="number" min="1" placeholder="e.g. 128000" />
        </div>
        <label class="flex items-center gap-2 text-sm"><Switch v-model="form.censored" /> Censored (applies safety refusals)</label>
        <label class="flex items-center gap-2 text-sm"><Switch v-model="form.enabled" /> Enabled</label>
        <DialogFooter>
          <Button type="button" variant="outline" @click="emit('update:open', false)">Cancel</Button>
          <Button type="submit" :disabled="saving">Save</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>
</template>
