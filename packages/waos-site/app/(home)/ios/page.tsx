import type { Metadata } from 'next';
import Link from 'next/link';
import { ArrowLeft, ArrowRight, ExternalLink, Plus } from 'lucide-react';
import { buttonVariants } from 'fumadocs-ui/components/ui/button';
import { CopyCommand } from '@/components/copy-command';
import { WaosIcon } from '@/components/waos-icon';
import { altStoreSourceHref, altStoreSourceUrl } from '@/lib/platform';
import { docsRoute } from '@/lib/shared';

export const metadata: Metadata = {
  title: 'Install WaOS on iOS',
  description: 'Install WaOS on iPhone and iPad using AltStore Classic.',
};

const altStoreUrl = 'https://altstore.io';

export default function IosInstallPage() {
  return (
    <main className="mx-auto flex w-full max-w-[680px] flex-1 flex-col px-6 py-14 sm:py-20">
      <div className="flex flex-col items-center text-center">
        <WaosIcon size={52} className="rounded-[13px] shadow-sm ring-1 ring-black/8 dark:ring-white/10" />
        <h1 className="mt-5 text-3xl font-semibold tracking-tight sm:text-4xl">Install WaOS on iOS</h1>
        <p className="mt-3 max-w-[480px] text-sm leading-relaxed text-fd-muted-foreground sm:text-base">
          WaOS for iPhone and iPad is distributed through AltStore Classic so updates arrive automatically.
        </p>
      </div>

      <ol className="mt-10 flex flex-col gap-4">
        <li className="rounded-xl border bg-fd-card p-6">
          <div className="flex items-start gap-4">
            <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-fd-primary/10 text-xs font-semibold text-fd-primary">
              1
            </span>
            <div className="min-w-0 flex-1">
              <h2 className="text-base font-semibold tracking-tight">Install AltStore Classic</h2>
              <p className="mt-1.5 text-sm leading-relaxed text-fd-muted-foreground">
                If you don&apos;t have AltStore Classic on your iPhone or iPad yet, download and set it up from
                altstore.io first.
              </p>
              <div className="mt-4">
                <a
                  href={altStoreUrl}
                  target="_blank"
                  rel="noreferrer"
                  className={buttonVariants({
                    color: 'outline',
                    className: 'h-9 gap-1.5 rounded-lg px-4 text-sm font-medium',
                  })}
                >
                  Download AltStore
                  <ExternalLink aria-hidden className="size-3.5" strokeWidth={1.75} />
                </a>
              </div>
            </div>
          </div>
        </li>

        <li className="rounded-xl border bg-fd-card p-6">
          <div className="flex items-start gap-4">
            <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-fd-primary/10 text-xs font-semibold text-fd-primary">
              2
            </span>
            <div className="min-w-0 flex-1">
              <h2 className="text-base font-semibold tracking-tight">Add the WaOS source</h2>
              <p className="mt-1.5 text-sm leading-relaxed text-fd-muted-foreground">
                Open this page on your iOS device and tap below to subscribe to WaOS in AltStore.
              </p>
              <div className="mt-4">
                <a
                  href={altStoreSourceHref}
                  className={buttonVariants({
                    color: 'primary',
                    className: 'h-10 gap-1.5 rounded-lg px-5 text-sm font-medium shadow-xs',
                  })}
                >
                  <Plus aria-hidden className="size-4" strokeWidth={2} />
                  Add to AltStore
                </a>
              </div>
              <div className="mt-4">
                <p className="mb-1.5 text-xs text-fd-muted-foreground">
                  Or paste the source URL into AltStore manually:
                </p>
                <CopyCommand command={altStoreSourceUrl} label="Copy AltStore source URL" compact />
              </div>
            </div>
          </div>
        </li>

        <li className="rounded-xl border bg-fd-card p-6">
          <div className="flex items-start gap-4">
            <span className="flex size-7 shrink-0 items-center justify-center rounded-full bg-fd-primary/10 text-xs font-semibold text-fd-primary">
              3
            </span>
            <div className="min-w-0 flex-1">
              <h2 className="text-base font-semibold tracking-tight">Install WaOS &amp; enable native speed</h2>
              <p className="mt-1.5 text-sm leading-relaxed text-fd-muted-foreground">
                Install <strong>WaOS</strong> from the WaOS source in AltStore. After launching WaOS, tap the status
                banner inside the app to connect your AltStore certificate for native ARM64 AOT execution.
              </p>
            </div>
          </div>
        </li>
      </ol>

      <div className="mt-10 flex items-center justify-between text-sm text-fd-muted-foreground">
        <Link href="/" className="inline-flex items-center gap-1.5 transition-colors hover:text-fd-foreground">
          <ArrowLeft aria-hidden className="size-4" />
          Back to home
        </Link>
        <Link
          href={`${docsRoute}/start`}
          className="inline-flex items-center gap-1.5 text-fd-primary underline-offset-4 hover:underline"
        >
          Documentation
          <ArrowRight aria-hidden className="size-4" />
        </Link>
      </div>
    </main>
  );
}
