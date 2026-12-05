<!-- @ai-purpose: Orchestrator settings form; Save/Discard live in the sticky island (§2.2.1). -->
<script setup>
import { computed, onBeforeUnmount, onMounted, reactive, ref } from 'vue';
import { toast } from 'vue-sonner';
import ConfirmDialog from '@/components/ConfirmDialog.vue';
import ModelPicker from '@/components/ModelPicker.vue';
import PageContainer from '@/components/PageContainer.vue';
import PageHeader from '@/components/PageHeader.vue';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Skeleton } from '@/components/ui/skeleton';
import { Textarea } from '@/components/ui/textarea';
import { api } from '@/lib/api';
import { NAV } from '@/nav';

const empty = () => ({ orchestrator_model_id: '', system_prompt: '', worker_model_id: '', uncensored_model_id: '', protocol_skill: '' });

const form = reactive(empty());
const saved = ref(JSON.stringify(empty()));
const providers = ref(null);
const configured = ref(false);
const saving = ref(false);
const discardOpen = ref(false);
const dirty = computed(() => JSON.stringify(form) !== saved.value);

function apply(view) {
  const s = view.settings ?? {};
  const next = empty();
  for (const key of Object.keys(next)) next[key] = s[key] ?? '';
  Object.assign(form, next);
  saved.value = JSON.stringify(form);
  configured.value = view.configured;
}

async function load() {
  try {
    const [list, view] = await Promise.all([api.providers(), api.orchestrator()]);
    providers.value = list;
    apply(view);
  } catch (e) {
    toast.error(e.message);
  }
}

async function save() {
  if (!dirty.value || saving.value) return;
  if (!form.orchestrator_model_id || !form.system_prompt.trim()) {
    toast.error('Choose a model and write a system prompt.');
    return;
  }
  saving.value = true;
  try {
    apply(
      await api.saveOrchestrator({
        orchestrator_model_id: form.orchestrator_model_id,
        system_prompt: form.system_prompt,
        worker_model_id: form.worker_model_id || null,
        uncensored_model_id: form.uncensored_model_id || null,
        protocol_skill: form.protocol_skill || null,
      }),
    );
    toast.success('Orchestrator settings saved');
  } catch (e) {
    toast.error(e.message);
  } finally {
    saving.value = false;
  }
}

function discard() {
  Object.assign(form, JSON.parse(saved.value));
}

function onKey(event) {
  if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 's') {
    event.preventDefault();
    save();
  }
}

onMounted(() => {
  window.addEventListener('keydown', onKey);
  load();
});
onBeforeUnmount(() => window.removeEventListener('keydown', onKey));
</script>

<template>
  <PageContainer width="form" :island="true">
    <PageHeader :icon="NAV.orchestrator.icon" :title="NAV.orchestrator.label" subtitle="The model and instructions that plan and summarise every run." />

    <Skeleton v-if="providers === null" class="h-72 rounded-xl" />
    <div v-else class="space-y-6">
      <p v-if="!configured" class="text-sm text-warning">Not configured: chat requests answer 503 until settings are saved.</p>
      <Card>
        <CardContent class="space-y-4">
          <div class="space-y-1.5">
            <Label>Orchestrator model</Label>
            <ModelPicker v-model="form.orchestrator_model_id" :providers="providers" />
          </div>
          <div class="space-y-1.5">
            <Label for="system-prompt">System prompt</Label>
            <Textarea id="system-prompt" v-model="form.system_prompt" rows="10" placeholder="Policy, house rules, what to delegate…" />
            <p class="text-xs text-muted-foreground">The persona comes from the Gravity Agent the client chooses, not from here.</p>
          </div>
        </CardContent>
      </Card>
      <Card>
        <CardContent class="space-y-4">
          <h2 class="font-semibold">Workers</h2>
          <div class="space-y-1.5">
            <Label>Worker model</Label>
            <ModelPicker v-model="form.worker_model_id" :providers="providers" none="Same as orchestrator" />
          </div>
          <div class="space-y-1.5">
            <Label>Uncensored model</Label>
            <ModelPicker v-model="form.uncensored_model_id" :providers="providers" none="None" :filter="(m) => !m.censored" />
            <p class="text-xs text-muted-foreground">Only models marked uncensored are listed.</p>
          </div>
          <div class="space-y-1.5">
            <Label for="protocol-skill">Protocol Skill</Label>
            <Input id="protocol-skill" v-model="form.protocol_skill" placeholder="Name of a Gravity Skill (empty = built-in protocol)" />
          </div>
        </CardContent>
      </Card>
    </div>

    <div v-if="dirty" class="fixed bottom-14 left-1/2 z-40 w-[calc(100%-2rem)] max-w-xl -translate-x-1/2">
      <div class="flex items-center gap-2 rounded-xl bg-card px-3 py-2 shadow-[0_8px_32px_-12px_rgba(0,0,0,0.6)] ring-1 ring-foreground/10 backdrop-blur-2xl backdrop-saturate-150">
        <span class="mr-auto text-xs text-muted-foreground">Unsaved changes</span>
        <Button variant="outline" @click="discardOpen = true">Discard</Button>
        <Button :disabled="saving" @click="save">Save</Button>
      </div>
    </div>
    <ConfirmDialog v-model:open="discardOpen" title="Discard changes?" text="The form returns to the saved settings." action="Discard" variant="warning" @confirm="discard" />
  </PageContainer>
</template>
