// @ai-purpose: The only REST client of the SPA (same origin; Vite proxies backend paths in dev).
// @ai-context: Errors follow {"error": {"code", "message"}} and are rethrown as Error objects whose
//   message is the server's. A 401 flips `auth.required`, which makes App.vue show the token screen.
//   The admin token lives in sessionStorage only.
import { reactive } from 'vue';

const TOKEN_KEY = 'helios.adminToken';

export const auth = reactive({ required: false, failed: false });

export function setToken(token) {
  auth.failed = false;
  auth.required = false;
  if (token) sessionStorage.setItem(TOKEN_KEY, token);
  else sessionStorage.removeItem(TOKEN_KEY);
}

async function request(path, { method = 'GET', body } = {}) {
  const headers = { accept: 'application/json' };
  const token = sessionStorage.getItem(TOKEN_KEY);
  if (token) headers.authorization = `Bearer ${token}`;
  if (body !== undefined) headers['content-type'] = 'application/json';
  const response = await fetch(path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  if (!response.ok) {
    let message = `${response.status} ${response.statusText}`;
    try {
      const data = await response.json();
      if (data?.error?.message) message = data.error.message;
    } catch {
      /* non-JSON error body */
    }
    if (response.status === 401) {
      auth.failed = Boolean(token);
      auth.required = true;
    }
    throw new Error(message);
  }
  return response.status === 204 ? null : response.json();
}

const enc = encodeURIComponent;
const provider = (id) => `/api/v1/providers/${enc(id)}`;

export const api = {
  status: () => request('/api/v1/status'),
  traces: (params) => {
    const query = new URLSearchParams(Object.entries(params).filter(([, v]) => v));
    return request(`/api/v1/traces?${query}`);
  },
  purgeTraces: () => request('/api/v1/traces', { method: 'DELETE' }),
  trace: (runId) => request(`/api/v1/traces/${enc(runId)}`),
  traceEvents: (runId, after) => request(`/api/v1/traces/${enc(runId)}/events?after=${after}`),
  cancelRun: (runId) => request(`/api/v1/runs/${enc(runId)}/cancel`, { method: 'POST' }),
  chat: (chatId) => request(`/api/v1/chats/${enc(chatId)}`),
  orchestrator: () => request('/api/v1/orchestrator'),
  saveOrchestrator: (body) => request('/api/v1/orchestrator', { method: 'PUT', body }),
  providerKinds: () => request('/api/v1/provider-kinds'),
  stats: (window) => request(`/api/v1/stats?window=${window}`),
  providerStats: () => request('/api/v1/providers/stats'),
  providerDetailStats: (id) => request(`${provider(id)}/stats`),
  providers: () => request('/api/v1/providers'),
  provider: (id) => request(provider(id)),
  createProvider: (body) => request('/api/v1/providers', { method: 'POST', body }),
  updateProvider: (id, body) => request(provider(id), { method: 'PUT', body }),
  deleteProvider: (id) => request(provider(id), { method: 'DELETE' }),
  testProvider: (id) => request(`${provider(id)}/test`, { method: 'POST' }),
  discoverModels: (id) => request(`${provider(id)}/models/discover`, { method: 'POST' }),
  addModel: (id, body) => request(`${provider(id)}/models`, { method: 'POST', body }),
  updateModel: (id, modelId, body) => request(`${provider(id)}/models/${enc(modelId)}`, { method: 'PUT', body }),
  removeModel: (id, modelId) => request(`${provider(id)}/models/${enc(modelId)}`, { method: 'DELETE' }),
};
