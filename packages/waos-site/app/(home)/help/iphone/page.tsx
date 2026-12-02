import type { Metadata } from 'next';
import Link from 'next/link';
import { buttonVariants } from 'fumadocs-ui/components/ui/button';
import { ContinueOnPhone } from './continue-on-phone';

export const metadata: Metadata = {
  title: 'WaOS on iPhone and iPad',
  description: 'Install WaOS on an iPhone or iPad through AltStore, in three steps.',
};

/** WaOS's source, as AltStore and SideStore add it. */
const SOURCE = 'https://download.waos.app/altstore.json';

/** The steps that install WaOS on an iPhone or iPad: AltStore, WaOS's source in it, WaOS. */
export default function IphoneInstall() {
  const source = encodeURIComponent(SOURCE);
  return (
    <main className="mx-auto flex w-full max-w-xl flex-col px-6 py-16">
      <h1 className="text-3xl font-semibold tracking-tight">WaOS on iPhone and iPad</h1>
      <p className="mt-3 text-fd-muted-foreground">WaOS on iOS needs a few more steps to install:</p>
      <ol className="mt-8 flex flex-col gap-8">
        <Step number={1}>
          First, install AltStore by following{' '}
          <a href="https://altstore.io" className="font-medium underline underline-offset-4">
            their instructions
          </a>
          .
        </Step>
        <Step number={2}>
          Then add WaOS&apos;s source to AltStore:
          <div className="mt-4">
            <a
              href={`altstore-classic://source?url=${source}`}
              className={buttonVariants({ color: 'primary', className: 'px-5 py-2.5' })}
            >
              Add WaOS to AltStore
            </a>
          </div>
          <p className="mt-3 text-sm text-fd-muted-foreground">
            Or add <code className="break-all">{SOURCE}</code> in AltStore&apos;s Sources.
          </p>
        </Step>
        <Step number={3}>Then install WaOS from AltStore.</Step>
      </ol>
      <p className="mt-10 text-sm text-fd-muted-foreground">
        WaOS needs AltStore to run apps at full speed.{' '}
        <Link href="/help/full-speed" className="underline underline-offset-4">
          Why?
        </Link>
      </p>
      <p className="mt-2 text-sm text-fd-muted-foreground">
        Using SideStore?{' '}
        <a href={`sidestore://source?url=${source}`} className="underline underline-offset-4">
          Add the source there
        </a>{' '}
        instead.
      </p>
      <ContinueOnPhone />
    </main>
  );
}

function Step({ number, children }: { number: number; children: React.ReactNode }) {
  return (
    <li className="flex gap-4">
      <span
        aria-hidden
        className="flex size-8 shrink-0 items-center justify-center rounded-full bg-fd-primary text-sm font-semibold text-fd-primary-foreground"
      >
        {number}
      </span>
      <div className="pt-1">{children}</div>
    </li>
  );
}
