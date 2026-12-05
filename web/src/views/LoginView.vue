<!--
  @ai-purpose: Admin token screen, shown when the API answers 401.
  @ai-context: The scene is the guideline's swappable login sub-theme (§12): self-contained in this
    file, deterministic, aria-hidden, pointer-events none, frozen under prefers-reduced-motion.
-->
<script setup>
import { ref } from 'vue';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { auth, setToken } from '@/lib/api';

const token = ref('');
function submit() {
  if (token.value.trim()) setToken(token.value.trim());
}
</script>

<template>
  <div class="login">
    <div class="corona" aria-hidden="true" />
    <Card class="relative z-10 w-full max-w-sm">
      <CardContent>
        <h1 class="text-2xl font-bold">Helios</h1>
        <p class="mt-1 mb-4 text-sm text-muted-foreground">Enter the admin token to manage this server.</p>
        <form class="space-y-3" @submit.prevent="submit">
          <div class="space-y-1.5">
            <Label for="admin-token">Admin token</Label>
            <Input id="admin-token" v-model="token" type="password" autocomplete="current-password" autofocus />
          </div>
          <p v-if="auth.failed" class="text-sm text-destructive-text">That token was not accepted.</p>
          <Button type="submit" class="w-full">Sign in</Button>
        </form>
      </CardContent>
    </Card>
  </div>
</template>

<style scoped>
.login {
  position: relative;
  display: flex;
  flex: 1;
  min-height: 100vh;
  align-items: center;
  justify-content: center;
  padding: 1rem;
  overflow: hidden;
}
.corona {
  position: absolute;
  width: 640px;
  height: 640px;
  border-radius: 9999px;
  pointer-events: none;
  background: radial-gradient(circle, rgba(255, 226, 168, 0.35) 0%, rgba(255, 194, 71, 0.2) 22%, rgba(255, 122, 51, 0.12) 42%, transparent 68%);
  animation: breathe 9s ease-in-out infinite;
}
@keyframes breathe {
  0%,
  100% {
    transform: scale(1);
    opacity: 0.85;
  }
  50% {
    transform: scale(1.08);
    opacity: 1;
  }
}
@media (prefers-reduced-motion: reduce) {
  .corona {
    animation: none;
  }
}
</style>
