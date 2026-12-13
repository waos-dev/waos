'use client';

import { Fragment } from 'react';
import Link from 'next/link';
import { ArrowRight, Download } from 'lucide-react';
import { buttonVariants } from 'fumadocs-ui/components/ui/button';
import { platformInfo, platformList, type PlatformInfo } from '@/lib/platform';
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
        {current?.href.startsWith('/ios') ? (
          <Link
            href={current.href}
            className={buttonVariants({
              color: 'primary',
              className: 'h-10 gap-2 rounded-lg px-5 text-sm font-medium shadow-xs',
            })}
          >
            <Download aria-hidden className="size-4" strokeWidth={2} />
            Install for {current.name}
          </Link>
        ) : (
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
        )}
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

      <p
        id="downloads"
        className="flex flex-wrap items-center justify-center gap-x-2.5 gap-y-1 text-xs text-fd-muted-foreground"
      >
        {current ? (
          <>
            <span>{current.detail}</span>
            <span aria-hidden className="inline-block h-2.5 w-px bg-fd-border" />
            <span>
              Also for <PlatformLinks items={others} />
            </span>
          </>
        ) : (
          <span>
            Available for <PlatformLinks items={others} />
          </span>
        )}
      </p>
    </div>
  );
}

function PlatformLinks({ items }: { items: readonly PlatformInfo[] }) {
  return (
    <>
      {items.map((item, index) => {
        const isLast = index === items.length - 1;
        const separator =
          index === 0 ? null : isLast ? (items.length === 2 ? ' and ' : ', and ') : ', ';
        const className =
          'font-medium text-fd-foreground/80 underline-offset-3 transition-colors hover:text-fd-primary hover:underline';
        return (
          <Fragment key={item.id}>
            {separator}
            {item.href.startsWith('/ios') ? (
              <Link href={item.href} className={className}>
                {item.name}
              </Link>
            ) : (
              <a href={item.href} className={className}>
                {item.name}
              </a>
            )}
          </Fragment>
        );
      })}
    </>
  );
}
