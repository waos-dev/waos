'use client';

import { Fragment } from 'react';
import { Check, Download } from 'lucide-react';
import { buttonVariants } from 'fumadocs-ui/components/ui/button';
import { useCopyButton } from 'fumadocs-ui/utils/use-copy-button';
import { BuildYourOwn } from '@/components/build-your-own';
import { downloadFor, iphoneInstall, platformInfo, platformList, type PlatformInfo } from '@/lib/platform';
import { useVisitorPlatform } from '@/lib/use-visitor-platform';

/**
 * The Hero's download CTA, agent dialog trigger, and platform links. Renders a neutral
 * "Download WaOS" button in static HTML so `/` stays CDN-cached, then specializes to the
 * visitor's platform on hydration while keeping every platform one click away below. On an
 * iPhone or iPad the button leads to the steps that install WaOS through AltStore.
 */
export function HeroDownload({ prompt, startUrl }: { prompt: string; startUrl: string }) {
  const visitor = useVisitorPlatform();
  const current = downloadFor(visitor);
  const others = current ? platformList.filter((item) => item.id !== current.id) : platformList;
  const linuxCommand = platformInfo('linux').installCommand!.command;
  const [copiedInstall, copyInstall] = useCopyButton(() => navigator.clipboard.writeText(linuxCommand));

  const onIphone = visitor === 'ios';
  const href = onIphone ? iphoneInstall.href : current ? current.href : '#downloads';
  const label = onIphone
    ? `Get WaOS for ${iphoneInstall.name}`
    : current
      ? `Download for ${current.name}`
      : 'Download WaOS';

  return (
    <>
      <div className="relative mt-9 flex flex-wrap justify-center gap-3">
        <a href={href} className={buttonVariants({ color: 'primary', className: 'gap-2 px-6 py-3 text-base' })}>
          <Download aria-hidden className="size-5" strokeWidth={2} />
          {label}
        </a>
        <BuildYourOwn prompt={prompt} startUrl={startUrl} />
      </div>
      <p id="downloads" className="relative mt-6 text-sm text-fd-muted-foreground">
        {current ? (
          <>
            {current.id === 'macos' ? current.detail : `${current.name} (${current.detail})`}
            {current.id === 'linux' && (
              <>
                , or copy{' '}
                <button
                  type="button"
                  onClick={copyInstall}
                  className="inline-flex items-center gap-1 font-medium text-fd-foreground underline underline-offset-4"
                >
                  <code>install.sh</code>
                  {copiedInstall && <Check aria-hidden className="size-3.5" />}
                </button>
              </>
            )}
            . Also for <PlatformLinks items={others} iphone />.
          </>
        ) : (
          <>
            {onIphone ? 'Also' : 'Available'} for <PlatformLinks items={others} iphone={!onIphone} />.
          </>
        )}
      </p>
    </>
  );
}

/** The links to `items`' downloads, and to the iPhone and iPad's steps where `iphone`. */
function PlatformLinks({ items, iphone = false }: { items: readonly PlatformInfo[]; iphone?: boolean }) {
  const links: { key: string; href: string; label: string }[] = items.map((item) => ({
    key: item.id,
    href: item.href,
    label: item.id === 'macos' ? `${item.name} (${item.detail})` : item.name,
  }));
  if (iphone) links.push({ key: 'ios', href: iphoneInstall.href, label: iphoneInstall.name });
  return (
    <>
      {links.map((link, index) => {
        const separator = index === 0 ? '' : index === links.length - 1 ? ' and ' : ', ';
        return (
          <Fragment key={link.key}>
            {separator}
            <a href={link.href} className="font-medium text-fd-foreground underline underline-offset-4">
              {link.label}
            </a>
          </Fragment>
        );
      })}
    </>
  );
}
