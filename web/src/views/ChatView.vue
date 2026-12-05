<!-- @ai-purpose: A chat's visible transcript and every run it started. -->
<script setup>
import { onMounted, ref } from 'vue';
import { toast } from 'vue-sonner';
import PageContainer from '@/components/PageContainer.vue';
import PageHeader from '@/components/PageHeader.vue';
import { Badge } from '@/components/ui/badge';
import { Card, CardContent } from '@/components/ui/card';
import { Skeleton } from '@/components/ui/skeleton';
import { api } from '@/lib/api';
import { clock, compact, shortId, statusLabel, statusVariant } from '@/lib/format';
import { navigate, setCrumb } from '@/lib/router';
import { NAV } from '@/nav';

const props = defineProps({ chatId: { type: String, required: true } });
const chat = ref(null);

onMounted(async () => {
  try {
    chat.value = await api.chat(props.chatId);
    setCrumb(`Chat ${shortId(props.chatId)}`);
  } catch (e) {
    toast.error(e.message);
  }
});

const text = (content) =>
  typeof content === 'string' ? content : Array.isArray(content) ? content.map((p) => p.text ?? '[image]').join('\n') : '';
</script>

<template>
  <PageContainer>
    <PageHeader :icon="NAV.traces.icon" :title="chat?.title ?? 'Chat'" :subtitle="chat ? `${chat.agent_name} · ${chat.project}` : ''" back="/traces" />
    <Skeleton v-if="!chat" class="h-64 rounded-xl" />
    <div v-else class="space-y-6">
      <Card>
        <CardContent class="space-y-3">
          <h2 class="font-semibold">Runs</h2>
          <button v-for="r in chat.runs" :key="r.run_id" class="flex w-full cursor-pointer items-center gap-3 text-left hover:text-primary" @click="navigate(`/traces/${r.run_id}`)">
            <span class="w-28 text-xs text-muted-foreground">{{ clock(r.started_at) }}</span>
            <span class="font-mono text-xs">{{ shortId(r.run_id) }}</span>
            <Badge :variant="statusVariant(r.status)">{{ statusLabel(r.status) }}</Badge>
            <span class="ml-auto text-xs text-muted-foreground">{{ compact(r.prompt_tokens + r.completion_tokens) }} tokens</span>
          </button>
        </CardContent>
      </Card>
      <Card v-for="m in chat.messages" :key="m.seq">
        <CardContent>
          <p class="mb-1 text-xs text-muted-foreground">{{ m.role }} · {{ clock(m.created_at) }}</p>
          <p class="whitespace-pre-wrap">{{ text(m.content) }}</p>
          <pre v-if="m.tool_calls" class="mt-2 overflow-auto rounded-lg bg-muted p-3 font-mono text-xs">{{ JSON.stringify(m.tool_calls, null, 2) }}</pre>
        </CardContent>
      </Card>
    </div>
  </PageContainer>
</template>
