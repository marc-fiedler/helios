// @ai-purpose: Stable per-entity accent hue from the brand tokens (guideline §16).
const HUES = ['var(--primary)', 'var(--flare)', 'var(--halo)'];

export function accentFor(id) {
  let hash = 0;
  for (const ch of String(id)) hash = (hash * 31 + ch.charCodeAt(0)) >>> 0;
  return HUES[hash % HUES.length];
}
