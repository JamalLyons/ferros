// Facts every page repeats. The release is the newest published tag, or in a release PR the one
// about to be published; the install command and the recordings in `recordings/` belong to it.
export const site = 'https://ferros.jamallyons.com';
export const repo = 'https://github.com/JamalLyons/ferros';
export const discord = 'https://discord.gg/THJnqmUSuC';
export const x = 'https://x.com/ferros_rs';
export const install = 'brew install jamallyons/tap/ferros';
export const release = '0.1.0-beta.4';
// Recordings carry the version that made them. Stops a release bump that forgot to record again.
export function fromRelease<T extends { ferros: string }>(recording: T): T {
  if (recording.ferros !== release) {
    throw new Error(
      `A recording is from Ferros ${recording.ferros}, but the site shows ${release}. Record again: tools/demo/capture/README.md`,
    );
  }
  return recording;
}
export const releaseUrl = `${repo}/releases/tag/${release}`;
export const tagline = 'The debugger that understands Rust';
// assets/social-preview/social-preview.png, copied to public/. Re-copy after re-rendering it, and
// change `v`: Discord, X and others cache a preview image by its URL.
export const shareImage = `${site}/social-preview.png?v=bore`;
export const shareImageAlt = `${tagline}: the Ferros logo and headline over etched steel folds around a glowing copper ring`;
