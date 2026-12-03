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
            { label: 'Getting started', slug: 'docs' },
            { label: 'Signing and permissions', slug: 'docs/signing' },
            { label: 'Walkthrough', slug: 'docs/walkthrough' },
          ],
        },
        {
          label: 'Using Ferros',
          items: [{ label: 'Command line', slug: 'docs/cli' }],
        },
        {
          label: 'Reference',
          items: [
            { label: 'Architecture', slug: 'docs/architecture' },
            { label: 'Roadmap', slug: 'docs/roadmap' },
          ],
        },
      ],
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
