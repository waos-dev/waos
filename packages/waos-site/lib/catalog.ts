import { officialSourceOrigin } from '@/lib/shared';

export type PackagePresentation = 'window' | 'terminal';

export interface CatalogPackage {
  id: string;
  slug: string;
  name: string;
  version?: string;
  description: string;
  presentation: PackagePresentation;
  commands: string[];
  homepage?: string;
  repository?: string;
  license?: string;
  iconUrl?: string;
}

/**
 * Curated baseline of verified WaOS4 apps and CLI ports so the site remains complete
 * offline or during static builds, and merges cleanly with live `list.waos.app` metadata.
 */
export const curatedPackages: readonly CatalogPackage[] = [
  {
    id: 'waos.app/zed',
    slug: 'zed',
    name: 'Zed',
    version: '0.1.0',
    description: 'GPU-accelerated code editor with native IME, file watching, and integrated terminal.',
    presentation: 'window',
    commands: [],
    homepage: 'https://zed.dev',
    repository: 'https://github.com/zed-industries/zed',
    license: 'GPL-3.0 / Apache-2.0',
    iconUrl: '/images/icons/zed.png',
  },
  {
    id: 'waos.app/ruffle',
    slug: 'ruffle',
    name: 'Ruffle',
    version: '0.8.0',
    description: 'Desktop Flash Player emulator powered by WebGPU, Web Audio, and WASI HTTP.',
    presentation: 'window',
    commands: [],
    homepage: 'https://ruffle.rs',
    repository: 'https://github.com/ruffle-rs/ruffle',
    license: 'MIT OR Apache-2.0',
    iconUrl: '/images/icons/ruffle.png',
  },
  {
    id: 'waos.app/hummingbird',
    slug: 'hummingbird',
    name: 'Hummingbird',
    version: '0.4.2',
    description: 'GPUI music player with SQLite library indexing and native WaOS audio playback.',
    presentation: 'window',
    commands: [],
    homepage: 'https://github.com/hummingbird-player/hummingbird',
    repository: 'https://github.com/hummingbird-player/hummingbird',
    license: 'Apache-2.0',
    iconUrl: '/images/icons/hummingbird.png',
  },
  {
    id: 'waos.app/ripgrep',
    slug: 'ripgrep',
    name: 'ripgrep',
    version: '16.0.0',
    description: 'Fast recursive regex search tool compiled directly from upstream Rust.',
    presentation: 'terminal',
    commands: ['rg'],
    homepage: 'https://github.com/BurntSushi/ripgrep',
    repository: 'https://github.com/BurntSushi/ripgrep',
    license: 'MIT OR Unlicense',
  },
  {
    id: 'waos.app/jaq',
    slug: 'jaq',
    name: 'jaq',
    version: '3.2.0',
    description: 'Fast JSON, YAML, and TOML query processor (jq clone in Rust).',
    presentation: 'terminal',
    commands: ['jaq'],
    homepage: 'https://github.com/01mf02/jaq',
    repository: 'https://github.com/01mf02/jaq',
    license: 'MIT',
  },
  {
    id: 'waos.app/xh',
    slug: 'xh',
    name: 'xh',
    version: '0.26.3',
    description: 'Friendly and fast HTTP/HTTPS CLI tool (HTTPie clone) over WASI 0.3 HTTP.',
    presentation: 'terminal',
    commands: ['xh'],
    homepage: 'https://github.com/ducaale/xh',
    repository: 'https://github.com/ducaale/xh',
    license: 'MIT',
  },
  {
    id: 'waos.app/lua',
    slug: 'lua',
    name: 'Lua',
    version: '5.4.7',
    description: 'Lightweight embeddable scripting language compiled from upstream ANSI C.',
    presentation: 'terminal',
    commands: ['lua'],
    homepage: 'https://www.lua.org/',
    repository: 'https://github.com/lua/lua',
    license: 'MIT',
  },
  {
    id: 'waos.app/brush',
    slug: 'brush',
    name: 'brush',
    version: '0.3.0',
    description: 'POSIX and bash-compatible interactive shell for WaOS virtual terminals.',
    presentation: 'terminal',
    commands: ['brush'],
    homepage: 'https://github.com/reubeno/brush',
    repository: 'https://github.com/reubeno/brush',
    license: 'MIT',
  },
];

interface RawSourcePackage {
  id?: string;
  slug?: string;
  name?: string;
  version?: string;
  description?: string;
  presentation?: string;
  commands?: string[];
  homepage?: string;
  repository?: string;
  license?: string;
  icon?: string;
}

interface RawSourceIndex {
  packages?: RawSourcePackage[];
}

function defaultSlug(id: string): string {
  const idx = id.lastIndexOf('/');
  return idx >= 0 ? id.slice(idx + 1) : id;
}

function normalizeRemotePackage(raw: RawSourcePackage, baseUrl: string): CatalogPackage | null {
  if (!raw.id || !raw.name) return null;
  const presentation: PackagePresentation = raw.presentation === 'terminal' ? 'terminal' : 'window';
  let iconUrl: string | undefined;
  if (raw.icon) {
    try {
      iconUrl = new URL(raw.icon, baseUrl).toString();
    } catch {
      iconUrl = undefined;
    }
  }
  return {
    id: raw.id,
    slug: raw.slug || defaultSlug(raw.id),
    name: raw.name,
    version: raw.version,
    description: raw.description ?? '',
    presentation,
    commands: Array.isArray(raw.commands) ? raw.commands : [],
    homepage: raw.homepage,
    repository: raw.repository,
    license: raw.license,
    iconUrl,
  };
}

/**
 * Loads the official WaOS package index from `list.waos.app/.well-known/waos/index.json`
 * (revalidated every 5 minutes) and merges it over {@link curatedPackages}.
 * Falls back cleanly to curated entries if the remote index is unreachable or empty.
 */
export async function loadCatalog(): Promise<CatalogPackage[]> {
  const indexUrl = `${officialSourceOrigin}/.well-known/waos/index.json`;
  const byId = new Map<string, CatalogPackage>(curatedPackages.map((pkg) => [pkg.id, pkg]));

  try {
    const response = await fetch(indexUrl, {
      headers: { Accept: 'application/json' },
      next: { revalidate: 300 },
      signal: AbortSignal.timeout(2500),
    });
    if (response.ok) {
      const data = (await response.json()) as RawSourceIndex;
      if (Array.isArray(data.packages)) {
        for (const raw of data.packages) {
          const parsed = normalizeRemotePackage(raw, indexUrl);
          if (!parsed) continue;
          const existing = byId.get(parsed.id);
          byId.set(parsed.id, {
            ...existing,
            ...parsed,
            description: parsed.description || existing?.description || '',
            iconUrl: parsed.iconUrl || existing?.iconUrl,
          });
        }
      }
    }
  } catch {
    // Offline or upstream unavailable during build/ISR: serve curated baseline cleanly.
  }

  return Array.from(byId.values());
}
