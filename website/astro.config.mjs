import sitemap from '@astrojs/sitemap';
import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import starlightVersions from 'starlight-versions';

// One Astro project. `src/pages/index.astro` is the marketing page at `/`.
// Starlight pages live in `src/content/docs/docs/`, so their URLs start at `/docs/`.
// `latest` is that directory (whatever trunk deploys). Archived copies are sibling
// folders created by starlight-versions; see README.md.
export default defineConfig({
  site: 'https://ferros.jamallyons.com',
  trailingSlash: 'always',
  integrations: [
    starlight({
      title: 'Ferros',
      description: 'A debugger for Rust, written in Rust, from the syscall up.',
      logo: {
        src: './src/assets/ferros-logo.png',
        alt: '',
      },
      favicon: '/Ferros_Logo_v3.png',
      customCss: ['./src/styles/starlight.css'],
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/JamalLyons/ferros' },
        { icon: 'x.com', label: 'X', href: 'https://x.com/ferros_rs' },
      ],
      editLink: {
        baseUrl: 'https://github.com/JamalLyons/ferros/edit/trunk/website/',
      },
      plugins: [
        starlightVersions({
          current: { label: 'Latest' },
          versions: [{ slug: '2026-12-03', label: '2026-12-03' }],
        }),
      ],
      sidebar: [
        {
          label: 'Start',
          items: [
            { label: 'Introduction', slug: 'docs' },
            { label: 'Install and build', slug: 'docs/installation' },
            { label: 'Signing and permissions', slug: 'docs/signing' },
            { label: 'Walkthrough', slug: 'docs/walkthrough' },
          ],
        },
        {
          label: 'Guides',
          items: [
            { label: 'Breakpoints', slug: 'docs/breakpoints' },
            { label: 'Stepping', slug: 'docs/stepping' },
            { label: 'Inspecting values', slug: 'docs/values' },
            { label: 'Processes and sessions', slug: 'docs/processes' },
          ],
        },
        {
          label: 'Reference',
          items: [
            { label: 'Command reference', slug: 'docs/cli' },
            { label: 'Platform support', slug: 'docs/platforms' },
          ],
        },
        {
          label: 'Internals',
          items: [
            { label: 'Architecture', slug: 'docs/architecture' },
            { label: 'Object files and DWARF', slug: 'docs/object-files' },
            { label: 'Unwinding', slug: 'docs/unwinding' },
            { label: 'Roadmap', slug: 'docs/roadmap' },
          ],
        },
      ],
      expressiveCode: {
        themes: ['vitesse-dark', 'vitesse-light'],
        useStarlightUiThemeColors: false,
        styleOverrides: {
          borderRadius: '6px',
          borderWidth: '1px',
          borderColor: 'var(--ferros-rule)',
          codeFontFamily: 'var(--__sl-font-mono)',
          codeFontSize: '0.8125rem',
          codeLineHeight: '1.7',
          codePaddingBlock: '0.9rem',
          codePaddingInline: '1.1rem',
          codeBackground: 'var(--ferros-code-bg)',
          uiFontFamily: 'var(--__sl-font)',
          uiFontSize: '0.75rem',
          focusBorder: 'var(--ferros-copper)',
          scrollbarThumbColor: 'var(--ferros-rule)',
          scrollbarThumbHoverColor: 'var(--ferros-faint)',
          frames: {
            shadowColor: 'transparent',
            frameBoxShadowCssValue: 'none',
            editorBackground: 'var(--ferros-code-bg)',
            editorTabBarBackground: 'var(--ferros-code-bar)',
            editorActiveTabBackground: 'var(--ferros-code-bg)',
            editorActiveTabForeground: 'var(--ferros-dim)',
            editorActiveTabBorderColor: 'transparent',
            editorActiveTabIndicatorTopColor: 'var(--ferros-copper)',
            editorActiveTabIndicatorBottomColor: 'transparent',
            editorTabBarBorderBottomColor: 'var(--ferros-rule)',
            terminalBackground: 'var(--ferros-code-bg)',
            terminalTitlebarBackground: 'var(--ferros-code-bar)',
            terminalTitlebarForeground: 'var(--ferros-faint)',
            terminalTitlebarBorderBottomColor: 'var(--ferros-rule)',
            terminalTitlebarDotsForeground: 'var(--ferros-rule)',
            terminalTitlebarDotsOpacity: '1',
            inlineButtonBackground: 'var(--ferros-dim)',
            inlineButtonForeground: 'var(--ferros-ink)',
            inlineButtonBorder: 'var(--ferros-rule)',
            tooltipSuccessBackground: 'var(--ferros-copper-deep)',
            tooltipSuccessForeground: '#ffffff',
          },
        },
      },
      head: [
        {
          tag: 'meta',
          attrs: { property: 'og:image', content: 'https://ferros.jamallyons.com/Ferros_Logo_v3.png' },
        },
      ],
    }),
    sitemap(),
  ],
});
