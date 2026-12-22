// The active theme's stills and colors, for the build. The folder is chosen in
// `website/theme.mjs`; nothing else on the site names a theme. The shader is in `shader.ts`:
// a browser script that imported this file would ship the full-size PNGs too.
import tokens from '@theme/theme.json';

export { default as stillWide } from '@theme/desktop.png';
export { default as stillTall } from '@theme/phone.png';

export const colors = { dark: tokens.dark as Record<string, string> & { bg: string } };
