<!-- @ai-purpose: Breadcrumb trail above detail pages (guideline §2.2), rendered once by App.vue. -->
<script setup>
import { PhCaretRight } from '@phosphor-icons/vue';
import { navigate } from '@/lib/router';

defineProps({ items: { type: Array, required: true } });
</script>

<template>
  <nav v-if="items.length > 1" class="mx-auto w-full max-w-6xl px-4 pt-4 text-xs text-muted-foreground" aria-label="Breadcrumb">
    <ol class="flex flex-wrap items-center gap-1.5">
      <li v-for="(item, i) in items" :key="i" class="flex items-center gap-1.5">
        <PhCaretRight v-if="i" :size="12" weight="bold" />
        <button v-if="i < items.length - 1" class="cursor-pointer hover:text-foreground" @click="navigate(item.path)">{{ item.label }}</button>
        <span v-else class="text-foreground">{{ item.label }}</span>
      </li>
    </ol>
  </nav>
</template>
