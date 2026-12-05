<!--
  @ai-purpose: Canonical page width and padding (guideline §2.1). `island` reserves room for the
    sticky context island (§2.2.1).
-->
<script setup>
defineProps({
  width: { type: String, default: 'data' }, // 'data' (max-w-6xl) | 'form' (max-w-4xl)
  island: { type: Boolean, default: false },
});
</script>

<template>
  <section class="mx-auto w-full px-4 pt-8" :class="[width === 'form' ? 'max-w-4xl' : 'max-w-6xl', island ? 'pb-24' : 'pb-8']">
    <slot />
  </section>
</template>
