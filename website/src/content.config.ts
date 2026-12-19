import { defineCollection } from 'astro:content';
import { glob } from 'astro/loaders';
import { z } from 'astro/zod';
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
  blog: defineCollection({
    loader: glob({
      base: './src/content/blog',
      pattern: '**/[^_]*.{md,mdx}',
    }),
    schema: z.object({
      title: z.string(),
      description: z.string(),
      pubDate: z.coerce.date(),
      updatedDate: z.coerce.date().optional(),
      author: z.string().default('Jamal Lyons'),
      tags: z.array(z.string()).default([]),
      draft: z.boolean().default(false),
      contributors: z
        .array(
          z.object({
            name: z.string(),
            url: z.string().url().optional(),
          }),
        )
        .default([]),
    }),
  }),
};
