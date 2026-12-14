import { iosReleases, releaseCacheHeaders } from '@/lib/releases';
import { siteOrigin } from '@/lib/shared';

export const dynamic = 'force-dynamic';

/**
 * AltStore / SideStore source JSON (`https://waos.app/altstore.json`).
 *
 * Dynamically projects every published GitHub release that ships a `WaOS-*-ios-arm64.ipa`
 * asset, using the R2 mirror (`download.waos.app`) once mirrored and falling back to GitHub
 * Releases immediately after upload.
 */
export async function GET() {
  const origin = siteOrigin();
  const entries = await iosReleases().catch(() => []);

  const source = {
    name: 'WaOS',
    identifier: 'app.waos.source',
    subtitle: 'Run WebAssembly apps natively on iOS.',
    description:
      'Run desktop and mobile WebAssembly (.wapk) apps natively with hardware Metal/WebGPU, Web Audio, and live-revocable permissions.',
    iconURL: `${origin}/images/icon.png`,
    website: origin,
    tintColor: '#007AFF',
    featuredApps: ['dev.waos.app'],
    apps: [
      {
        name: 'WaOS',
        bundleIdentifier: 'dev.waos.app',
        developerName: 'WaOS',
        subtitle: 'WebAssembly apps, natively on iOS',
        localizedDescription:
          'WaOS runs WASI 0.3 WebAssembly (.wapk) apps natively on iOS with hardware Metal/WebGPU, Web Audio, and live-revocable permissions.\n\nConnect your AltStore signing certificate inside WaOS to enable native ARM64 AOT execution.',
        iconURL: `${origin}/images/icon.png`,
        tintColor: '#007AFF',
        category: 'utilities',
        screenshotURLs: [`${origin}/images/screenshots/launcher-phone.png`],
        versions: entries.map((entry) => ({
          version: entry.version,
          buildVersion: entry.version,
          date: entry.publishedAt,
          localizedDescription: entry.notes || `WaOS ${entry.version}`,
          downloadURL: entry.download.url,
          size: entry.download.size,
          minOSVersion: '15.0',
        })),
        // Must list every entitlement the .ipa is signed with and every `NS*UsageDescription` in
        // its Info.plist, or AltStore warns that the app asks for permissions the source doesn't
        // name. The entitlements are `apps/waos/ios/app.entitlements` plus `get-task-allow`,
        // which `cargo waft build ipa --no-codesign` adds as a development profile would.
        appPermissions: {
          entitlements: ['com.apple.developer.kernel.increased-memory-limit', 'get-task-allow'],
          privacy: {},
        },
      },
    ],
    news: [],
  };

  return Response.json(source, { headers: releaseCacheHeaders });
}
