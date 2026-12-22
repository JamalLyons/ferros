import { hasPublishedPosts } from '../lib/blog';
import { discord, repo } from './site';

export interface NavLink {
  label: string;
  href: string;
}

// Shown in the header on every page. The blog joins once a post is published.
export async function siteLinks(): Promise<NavLink[]> {
  return [
    { label: 'Docs', href: '/docs/' },
    { label: 'Compare', href: '/compare/' },
    ...((await hasPublishedPosts()) ? [{ label: 'Blog', href: '/blog/' }] : []),
    { label: 'GitHub', href: repo },
    { label: 'Discord', href: discord },
  ];
}
