// @ai-purpose: The single source of truth for navigation labels and icons (rail + page headers).
import { PhBookOpen, PhGauge, PhPath, PhPlugs, PhSunHorizon } from '@phosphor-icons/vue';

export const NAV = {
  dashboard: { path: '/', label: 'Dashboard', icon: PhGauge },
  providers: { path: '/providers', label: 'Providers', icon: PhPlugs },
  orchestrator: { path: '/orchestrator', label: 'Orchestrator', icon: PhSunHorizon },
  traces: { path: '/traces', label: 'Traces', icon: PhPath },
};

export const API_DOCS = { href: '/swagger-ui', label: 'API docs', icon: PhBookOpen };
