<!-- @ai-purpose: Everything about one model call: numbers, prompt, output, its tool calls. -->
<script setup>
import { computed } from 'vue';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { compact, duration } from '@/lib/format';

const props = defineProps({
  call: { type: Object, default: null },
  events: { type: Array, default: () => [] },
  tools: { type: Array, default: () => [] },
});
const emit = defineEmits(['close']);

const payload = (kind) => props.events.find((e) => e.kind === kind && e.payload.call_id === props.call?.id)?.payload;
const request = computed(() => payload('llm.request'));
const response = computed(() => payload('llm.response'));
const toolCalls = computed(() => props.tools.filter((t) => t.llm_call_id === props.call?.id));
const show = (v) => (typeof v === 'string' ? v : JSON.stringify(v, null, 2));
</script>

<template>
  <Dialog :open="Boolean(call)" @update:open="(open) => open || emit('close')">
    <DialogContent v-if="call" class="max-h-[85vh] overflow-y-auto sm:max-w-3xl">
      <DialogHeader>
        <DialogTitle>{{ call.purpose }} · {{ call.model }}</DialogTitle>
        <DialogDescription>{{ call.provider }}</DialogDescription>
      </DialogHeader>
      <dl class="grid grid-cols-2 gap-3 text-sm sm:grid-cols-4">
        <div><dt class="text-xs text-muted-foreground">Tokens in / out</dt><dd>{{ compact(call.prompt_tokens) }} / {{ compact(call.completion_tokens) }}</dd></div>
        <div><dt class="text-xs text-muted-foreground">Time to first token</dt><dd>{{ duration(call.ttft_ms) }}</dd></div>
        <div><dt class="text-xs text-muted-foreground">Duration</dt><dd>{{ duration(call.latency_ms) }}</dd></div>
        <div><dt class="text-xs text-muted-foreground">Tokens/s</dt><dd>{{ call.tokens_per_sec?.toFixed(1) ?? '–' }}</dd></div>
      </dl>
      <p v-if="call.error" class="text-sm text-destructive-text">{{ call.error }}</p>
      <div v-if="request">
        <h3 class="mb-1 text-sm font-medium">Prompt</h3>
        <pre class="max-h-64 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs whitespace-pre-wrap">{{ show(request.prompt) }}</pre>
      </div>
      <div v-if="response">
        <h3 class="mb-1 text-sm font-medium">Output</h3>
        <pre class="max-h-64 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs whitespace-pre-wrap">{{ show(response.text) || (response.tool_calls?.length ? show(response.tool_calls) : '–') }}</pre>
      </div>
      <div v-if="toolCalls.length">
        <h3 class="mb-1 text-sm font-medium">Tool calls</h3>
        <div v-for="t in toolCalls" :key="t.id" class="mb-2 rounded-lg bg-muted p-3 font-mono text-xs">
          <p>{{ t.name }} · {{ duration(t.latency_ms) }} · {{ t.status }}</p>
          <pre class="mt-1 whitespace-pre-wrap">{{ show(t.arguments) }}</pre>
          <pre v-if="t.result_preview" class="mt-1 max-h-32 overflow-auto whitespace-pre-wrap text-muted-foreground">{{ t.result_preview }}</pre>
        </div>
      </div>
    </DialogContent>
  </Dialog>
</template>
