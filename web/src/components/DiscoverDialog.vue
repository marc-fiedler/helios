<!-- @ai-purpose: Pick models from the provider's own list; each row gets its censored flag. -->
<script setup>
import { computed, ref, watch } from 'vue';
import { PhMagnifyingGlass, PhX } from '@phosphor-icons/vue';
import { toast } from 'vue-sonner';
import SpecialisationPicker from '@/components/SpecialisationPicker.vue';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Skeleton } from '@/components/ui/skeleton';
import { Switch } from '@/components/ui/switch';
import { api } from '@/lib/api';
import { defaultSpecialisation, isComplete } from '@/lib/specialisations';

const props = defineProps({
  open: { type: Boolean, default: false },
  providerId: { type: String, required: true },
});
const emit = defineEmits(['update:open', 'saved']);

const rows = ref(null);
const query = ref('');
const saving = ref(false);
const visible = computed(() =>
  (rows.value ?? []).filter((r) => r.model_id.toLowerCase().includes(query.value.toLowerCase())),
);
const selected = computed(() => (rows.value ?? []).filter((r) => r.selected));

watch(
  () => props.open,
  async (open) => {
    if (!open) return;
    rows.value = null;
    query.value = '';
    try {
      const found = await api.discoverModels(props.providerId);
      rows.value = found.map((m) => ({ ...m, selected: false, censored: true, ...defaultSpecialisation() }));
    } catch (e) {
      toast.error(e.message);
      emit('update:open', false);
    }
  },
);

async function save() {
  saving.value = true;
  try {
    for (const row of selected.value) {
      await api.addModel(props.providerId, {
        model_id: row.model_id,
        display_name: row.display_name,
        censored: row.censored,
        context_window: row.context_window,
        purposes: row.purposes,
        complexities: row.complexities,
      });
    }
    toast.success(`${selected.value.length} model(s) added`);
    emit('update:open', false);
  } catch (e) {
    toast.error(e.message);
  } finally {
    emit('saved');
    saving.value = false;
  }
}
</script>

<template>
  <Dialog :open="open" @update:open="emit('update:open', $event)">
    <DialogContent class="sm:max-w-2xl">
      <DialogHeader>
        <DialogTitle>Discover models</DialogTitle>
        <DialogDescription>Tick the models to add. Leave "censored" on unless a model answers without safety refusals.</DialogDescription>
      </DialogHeader>
      <div class="relative">
        <PhMagnifyingGlass :size="14" weight="bold" class="absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground" />
        <Input v-model="query" placeholder="Search models" class="pr-7 pl-7" />
        <button v-if="query" type="button" title="Clear search" class="absolute top-1/2 right-2 -translate-y-1/2 text-muted-foreground hover:text-foreground" @click="query = ''">
          <PhX :size="14" weight="bold" />
        </button>
      </div>
      <div class="max-h-80 overflow-y-auto">
        <div v-if="rows === null" class="space-y-2"><Skeleton v-for="i in 4" :key="i" class="h-10 rounded-xl" /></div>
        <p v-else-if="!visible.length" class="p-6 text-center text-sm text-muted-foreground">No models match.</p>
        <div v-for="row in visible" :key="row.model_id" class="border-b py-2 last:border-b-0">
          <div class="flex items-center gap-3">
            <Checkbox v-model="row.selected" :disabled="row.added" :aria-label="`Add ${row.model_id}`" />
            <div class="min-w-0 flex-1">
              <p class="truncate font-mono text-xs">{{ row.model_id }}</p>
              <p v-if="row.added" class="text-xs text-muted-foreground">already added</p>
            </div>
            <label v-if="row.selected" class="flex items-center gap-2 text-xs"><Switch v-model="row.censored" /> censored</label>
          </div>
          <SpecialisationPicker v-if="row.selected" v-model:purposes="row.purposes" v-model:complexities="row.complexities" class="mt-2 pl-7" />
        </div>
      </div>
      <DialogFooter>
        <Button variant="outline" @click="emit('update:open', false)">Cancel</Button>
        <Button :disabled="saving || !selected.length || !selected.every(isComplete)" @click="save">Add {{ selected.length || '' }}</Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
