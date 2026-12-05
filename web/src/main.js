// @ai-purpose: SPA bootstrap — self-hosted fonts (no CDN), global styles, root component.
import { createApp } from 'vue';
import '@fontsource/raleway/300.css';
import '@fontsource/raleway/400.css';
import '@fontsource/raleway/500.css';
import '@fontsource/raleway/600.css';
import '@fontsource/raleway/700.css';
import 'vue-sonner/style.css';
import App from './App.vue';
import './style.css';

createApp(App).mount('#app');
