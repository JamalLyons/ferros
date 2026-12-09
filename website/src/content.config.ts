import { defineCollection } from 'astro:content';
import { glob } from 'astro/loaders';
import { docsSchema } from '@astrojs/starlight/schema';

export const collections = {
  docs: defineCollection({
    loader: glob({
      base: '../docs/guide',
      pattern: '**/[^_]*.{md,mdx}',
      generateId: ({ entry }) => {
        const slug = entry
          .replace(/\.(md|mdx)$/i, '')
          .replace(/(^|\/)index$/i, '');
        return slug ? `docs/${slug}` : 'docs';
      },
    }),
    schema: docsSchema(),
  }),
};
