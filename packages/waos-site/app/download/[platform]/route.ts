import { isPlatform, latestRelease, releaseCacheHeaders } from '@/lib/releases';

export const dynamic = 'force-dynamic';

/**
 * `/download/macos`, `/download/windows`, `/download/linux`, `/download/android`:
 * the newest release's file for that system, by a redirect to its copy on download.waos.app, or
 * to GitHub before the release is mirrored. `/download/ios` redirects to the `/ios` AltStore
 * install page instead of serving a standalone `.ipa`.
 */
export async function GET(_request: Request, { params }: { params: Promise<{ platform: string }> }) {
  const { platform } = await params;
  if (platform === 'ios') {
    return new Response(null, {
      status: 302,
      headers: {
        Location: '/ios',
        'Cache-Control': 'no-store',
      },
    });
  }
  if (!isPlatform(platform)) {
    return new Response(`No download for "${platform}": macos, windows, linux, ios or android.\n`, {
      status: 404,
      headers: { 'Cache-Control': 'no-store' },
    });
  }
  const download = (await latestRelease()).downloads[platform];
  if (!download) {
    return new Response(`The newest release has no ${platform} download yet.\n`, {
      status: 404,
      headers: { 'Cache-Control': 'no-store' },
    });
  }
  return new Response(null, {
    status: 302,
    headers: {
      Location: download.url,
      ...releaseCacheHeaders,
    },
  });
}
