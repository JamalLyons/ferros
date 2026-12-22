import { getCollection, type CollectionEntry } from 'astro:content';

export type BlogPost = CollectionEntry<'blog'>;

export { site as SITE_URL } from '../data/site';
import { site as SITE_URL } from '../data/site';
export const BLOG_TITLE = 'Ferros Blog';
export const BLOG_DESCRIPTION =
  'Deep dives on Mach, DWARF, unwinding, and building a Rust debugger from the syscall up.';

/**
 * Draft posts stay hidden in production builds so unreviewed drafts never publish on a push
 * to `trunk`. Preview them locally with `pnpm dev` or `SHOW_DRAFTS=1 pnpm build`.
 */
export function includeDrafts(): boolean {
  return import.meta.env.DEV || process.env.SHOW_DRAFTS === '1';
}

export async function getBlogPosts(): Promise<BlogPost[]> {
  const showDrafts = includeDrafts();
  const posts = await getCollection('blog', ({ data }) => showDrafts || !data.draft);
  return posts.sort((a, b) => b.data.pubDate.valueOf() - a.data.pubDate.valueOf());
}

/** True once one non-draft post exists. Drafts never put the blog in the header or footer. */
export async function hasPublishedPosts(): Promise<boolean> {
  return (await getCollection('blog', ({ data }) => !data.draft)).length > 0;
}

export function postPath(id: string): string {
  return `/blog/${id}/`;
}

export function postAbsoluteUrl(id: string): string {
  return `${SITE_URL}${postPath(id)}`;
}

export function formatPostDate(date: Date): string {
  return new Intl.DateTimeFormat('en-US', {
    year: 'numeric',
    month: 'long',
    day: 'numeric',
    timeZone: 'UTC',
  }).format(date);
}
