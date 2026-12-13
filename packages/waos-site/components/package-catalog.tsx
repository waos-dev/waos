'use client';

import { useState } from 'react';
import { ArrowUpRight } from 'lucide-react';
import type { CatalogPackage, PackagePresentation } from '@/lib/catalog';
import { CopyCommand } from '@/components/copy-command';

type Filter = 'all' | PackagePresentation;

const filters: readonly { id: Filter; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'window', label: 'Apps' },
  { id: 'terminal', label: 'CLI' },
];

/**
 * Filterable package catalog showing available WaOS GUI applications and CLI tools,
 * with real full-bleed app icons and one-click `waos install` commands.
 */
export function PackageCatalog({ packages }: { packages: readonly CatalogPackage[] }) {
  const [filter, setFilter] = useState<Filter>('all');

  const visible = filter === 'all' ? packages : packages.filter((pkg) => pkg.presentation === filter);

  return (
    <div>
      <div className="flex flex-wrap items-center justify-between gap-4">
        <div
          role="tablist"
          aria-label="Filter packages"
          className="inline-flex rounded-lg border bg-fd-muted/40 p-0.5 text-sm"
        >
          {filters.map((item) => {
            const active = filter === item.id;
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setFilter(item.id)}
                className={`rounded-md px-3 py-1 text-xs font-medium transition-colors ${
                  active
                    ? 'bg-fd-background text-fd-foreground shadow-xs'
                    : 'text-fd-muted-foreground hover:text-fd-foreground'
                }`}
              >
                {item.label}
              </button>
            );
          })}
        </div>

        <p className="text-xs text-fd-muted-foreground">
          Default index: <code className="font-mono text-fd-foreground">list.waos.app</code>
        </p>
      </div>

      <div className="mt-5 grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
        {visible.map((pkg) => (
          <PackageCard key={pkg.id} pkg={pkg} />
        ))}
      </div>

      <div className="mt-5 flex flex-col gap-2 rounded-xl border bg-fd-card/60 px-4 py-3 text-xs text-fd-muted-foreground sm:flex-row sm:items-center sm:justify-between">
        <span>No central gatekeeping—install directly from any GitHub repo or domain.</span>
        <code className="max-w-full overflow-x-auto font-mono text-fd-foreground sm:shrink-0">
          waos install github.com/owner/repo
        </code>
      </div>
    </div>
  );
}

function PackageCard({ pkg }: { pkg: CatalogPackage }) {
  const installTarget = pkg.slug || pkg.id;
  const installCmd = `waos install ${installTarget}`;
  const link = pkg.homepage ?? pkg.repository;

  return (
    <article className="flex min-w-0 flex-col justify-between rounded-xl border bg-fd-card p-5 transition-colors hover:border-fd-primary/40">
      <div>
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 items-center gap-3">
            <PackageIcon name={pkg.name} iconUrl={pkg.iconUrl} />
            <div className="min-w-0">
              <div className="flex items-baseline gap-2">
                <h3 className="truncate text-sm font-semibold text-fd-foreground">{pkg.name}</h3>
                {pkg.version && (
                  <span className="font-mono text-[11px] text-fd-muted-foreground">{pkg.version}</span>
                )}
              </div>
              <p className="truncate font-mono text-[11px] text-fd-muted-foreground">{pkg.id}</p>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <span className="rounded-md border px-1.5 py-0.5 text-[11px] font-medium text-fd-muted-foreground">
              {pkg.presentation === 'window' ? 'App' : 'CLI'}
            </span>
            {link && (
              <a
                href={link}
                target="_blank"
                rel="noreferrer"
                aria-label={`${pkg.name} project link`}
                className="rounded-md p-1 text-fd-muted-foreground transition-colors hover:bg-fd-accent hover:text-fd-foreground"
              >
                <ArrowUpRight aria-hidden className="size-3.5" />
              </a>
            )}
          </div>
        </div>

        <p className="mt-3 text-sm leading-relaxed text-fd-muted-foreground">{pkg.description}</p>
      </div>

      <div className="mt-4 border-t pt-3">
        <CopyCommand command={installCmd} label={`Copy ${installCmd}`} compact />
      </div>
    </article>
  );
}

function PackageIcon({ name, iconUrl }: { name: string; iconUrl?: string }) {
  if (iconUrl) {
    return (
      // eslint-disable-next-line @next/next/no-img-element -- local or remote package icon
      <img
        src={iconUrl}
        alt=""
        width={40}
        height={40}
        className="size-10 shrink-0 rounded-[9px] object-cover shadow-xs ring-1 ring-black/10 dark:ring-white/10"
      />
    );
  }

  return (
    <span
      aria-hidden
      className="flex size-10 shrink-0 items-center justify-center rounded-[9px] border bg-fd-muted/50 text-sm font-semibold text-fd-foreground"
    >
      {name.slice(0, 1).toUpperCase()}
    </span>
  );
}
