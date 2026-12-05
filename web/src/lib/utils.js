// @ai-purpose: shadcn-vue's `cn()` class-merge helper (clsx + tailwind-merge).
import { clsx } from 'clsx';
import { twMerge } from 'tailwind-merge';

export function cn(...inputs) {
  return twMerge(clsx(inputs));
}
