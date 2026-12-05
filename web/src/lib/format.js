// @ai-purpose: Display formatting shared by traces, providers and the dashboard.
export const compact = (n) =>
  n === null || n === undefined ? '–' : Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 }).format(n);

/** Tokens per second: whole numbers from 100 up, K/M beyond a thousand. */
export const rate = (n) => (n === null || n === undefined ? '–' : compact(n >= 100 ? Math.round(n) : n));

export function duration(ms) {
  if (ms === null || ms === undefined) return '–';
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)}s`;
  return `${Math.floor(s / 60)}m${String(Math.round(s % 60)).padStart(2, '0')}`;
}

export function clock(value) {
  if (!value) return '–';
  const d = new Date(value);
  const today = new Date().toDateString() === d.toDateString();
  return d.toLocaleString('en-GB', today ? { timeStyle: 'medium' } : { dateStyle: 'short', timeStyle: 'short' });
}

export const shortId = (id) => (id ? `${id.slice(0, 4)}…${id.slice(-2)}` : '–');

/** Badge variant of a run or agent status. */
export function statusVariant(status) {
  if (['completed', 'succeeded', 'ok'].includes(status)) return 'success';
  if (['failed', 'error', 'rate_limited'].includes(status)) return 'destructive';
  if (['completed_with_errors', 'interrupted', 'cancelled', 'skipped', 'awaiting_client_tool'].includes(status)) return 'warning';
  return 'info';
}

export const statusLabel = (status) => (status ?? '').replaceAll('_', ' ');
