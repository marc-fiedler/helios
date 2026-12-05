<script setup>
import { PhCompass } from '@phosphor-icons/vue';
import EmptyState from '@/components/EmptyState.vue';
import PageContainer from '@/components/PageContainer.vue';
import { Button } from '@/components/ui/button';
import { navigate } from '@/lib/router';
</script>

<template>
  <PageContainer>
    <EmptyState :icon="PhCompass" title="Page not found" text="There is nothing at this address.">
      <Button @click="navigate('/')">Go to the dashboard</Button>
    </EmptyState>
  </PageContainer>
</template>
