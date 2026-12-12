'use client';

import { Fragment } from 'react';
import Link from 'next/link';
import { ArrowRight, Download } from 'lucide-react';
import { buttonVariants } from 'fumadocs-ui/components/ui/button';
import {
  altStoreSourceHref,
  platformInfo,
  platformList,
  sideStoreSourceHref,
  type PlatformInfo,
} from '@/lib/platform';
import { useVisitorPlatform } from '@/lib/use-visitor-platform';

/**
 * Hero primary actions: Cupertino-blue platform-aware Download button + Docs link,
 * followed by a quiet single-line list of supported platforms.
 */
export function HeroDownload({ startUrl }: { startUrl: string }) {
  const visitor = useVisitorPlatform();
  const current = visitor === 'other' ? undefined : platformInfo(visitor);
  const others = current ? platformList.filter((item) => item.id !== current.id) : platformList;

  return (
    <div className="mt-7 flex flex-col items-center gap-3.5">
      <div className="flex flex-wrap items-center justify-center gap-3">
        <a
          href={current ? current.href : '#downloads'}
          className={buttonVariants({
            color: 'primary',
            className: 'h-10 gap-2 rounded-lg px-5 text-sm font-medium shadow-xs',
          })}
        >
          <Download aria-hidden className="size-4" strokeWidth={2} />
          {current ? `Download for ${current.name}` : 'Download WaOS'}
        </a>
        <Link
          href={startUrl}
          className={buttonVariants({
            color: 'outline',
            className: 'h-10 gap-1.5 rounded-lg px-5 text-sm font-medium',
          })}
        >
          Documentation
          <ArrowRight aria-hidden className="size-4" strokeWidth={1.75} />
        </Link>
      </div>

      <p id="downloads" className="text-xs text-fd-muted-foreground">
        {current ? (
          <>
            {current.name} ({current.detail}) · Also for <PlatformLinks items={others} />
          </>
        ) : (
          <>
            Available for <PlatformLinks items={others} />
          </>
        )}
      </p>

      {current?.id === 'ios' && (
        <p className="text-xs text-fd-muted-foreground">
          Install via{' '}
          <a
            href={sideStoreSourceHref}
            className="font-medium text-fd-primary underline decoration-fd-primary/40 underline-offset-4 hover:decoration-fd-primary"
          >
            Add to SideStore
          </a>
          {' · '}
          <a
            href={altStoreSourceHref}
            className="font-medium text-fd-primary underline decoration-fd-primary/40 underline-offset-4 hover:decoration-fd-primary"
          >
            Add to AltStore
          </a>
          {' · '}
          <a
            href="/altstore.json"
            className="text-fd-foreground/85 underline decoration-fd-border underline-offset-4 hover:text-fd-primary hover:decoration-fd-primary"
          >
            altstore.json
          </a>
        </p>
      )}
    </div>
  );
}

function PlatformLinks({ items }: { items: readonly PlatformInfo[] }) {
  return (
    <>
      {items.map((item, index) => (
        <Fragment key={item.id}>
          {index > 0 && ' · '}
          <a
            href={item.href}
            className="text-fd-foreground/85 underline decoration-fd-border underline-offset-4 transition-colors hover:text-fd-primary hover:decoration-fd-primary"
          >
            {item.name}
          </a>
        </Fragment>
      ))}
    </>
  );
}
