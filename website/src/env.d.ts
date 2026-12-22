/// <reference path="../.astro/types.d.ts" />
/// <reference types="astro/client" />

// `@theme` is the active folder of `themes/`, chosen in `theme.mjs`.
declare module '@theme/metal.frag?raw' {
  const source: string;
  export default source;
}
declare module '@theme/theme.json' {
  const theme: { name: string; dark: Record<string, string>; art: { startTime: number; timeScale: number } };
  export default theme;
}
declare module '@theme/desktop.png' {
  const image: ImageMetadata;
  export default image;
}
declare module '@theme/phone.png' {
  const image: ImageMetadata;
  export default image;
}
