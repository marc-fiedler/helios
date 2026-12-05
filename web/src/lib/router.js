// @ai-purpose: Tiny history router (no vue-router, like the sibling apps).
// @ai-context: Routes are patterns with `:name` segments. `navigate()` fades the page out, swaps
//   the route and fades back in (guideline §14). Breadcrumb labels for dynamic segments are set by
//   the views through `setCrumb()`.
import { reactive } from 'vue';

export const route = reactive({
  path: window.location.pathname,
  transitioning: false,
  /** Label of the entity a detail route shows (for breadcrumbs). */
  crumb: '',
});

export function match(pattern, path) {
  const want = pattern.split('/').filter(Boolean);
  const have = path.split('/').filter(Boolean);
  if (want.length !== have.length) return null;
  const params = {};
  for (let i = 0; i < want.length; i++) {
    if (want[i].startsWith(':')) params[want[i].slice(1)] = decodeURIComponent(have[i]);
    else if (want[i] !== have[i]) return null;
  }
  return params;
}

function apply(path) {
  route.crumb = '';
  route.path = path;
  window.scrollTo(0, 0);
}

export function navigate(target) {
  if (target === route.path) return;
  route.transitioning = true;
  setTimeout(() => {
    window.history.pushState({}, '', target);
    apply(target);
    route.transitioning = false;
  }, 130);
}

export function setCrumb(label) {
  route.crumb = label;
}

window.addEventListener('popstate', () => apply(window.location.pathname));
