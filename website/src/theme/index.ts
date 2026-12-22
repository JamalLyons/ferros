// The active theme's art and colors. The folder is chosen in `website/theme.mjs`; nothing
// else on the site names a theme.
import tokens from '@theme/theme.json';

export { default as shader } from '@theme/metal.frag?raw';
export { default as stillWide } from '@theme/desktop.png';
export { default as stillTall } from '@theme/phone.png';

export const colors = { dark: tokens.dark as Record<string, string> & { bg: string } };
export const art = tokens.art;
