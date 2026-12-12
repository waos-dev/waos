'use client';

import { useState } from 'react';

type FormFactor = 'desktop' | 'mobile';

/**
 * Interactive real-screenshot showcase for the Hero: switches between actual WaOS
 * Desktop (macOS) and Mobile (iOS/Android Deck) captures without fake mock chrome.
 */
export function ShellPreview() {
  const [mode, setMode] = useState<FormFactor>('desktop');

  return (
    <div className="mt-10 flex flex-col items-center">
      <div
        role="tablist"
        aria-label="Preview form factor"
        className="inline-flex rounded-lg border bg-fd-muted/50 p-0.5 text-xs font-medium"
      >
        {(
          [
            ['desktop', 'Desktop'],
            ['mobile', 'Mobile'],
          ] as const
        ).map(([id, label]) => {
          const active = mode === id;
          return (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={active}
              onClick={() => setMode(id)}
              className={`rounded-md px-3.5 py-1.5 transition-colors ${
                active
                  ? 'bg-fd-background text-fd-foreground shadow-xs'
                  : 'text-fd-muted-foreground hover:text-fd-foreground'
              }`}
            >
              {label}
            </button>
          );
        })}
      </div>

      <div className="mt-5 flex w-full justify-center">
        {mode === 'desktop' ? (
          <figure className="w-full max-w-[760px]">
            <div className="relative overflow-hidden rounded-2xl border bg-[#f2f2f5] shadow-xl ring-1 ring-black/5 dark:ring-white/10">
              {/* macOS traffic lights aligned with WaOS's 52pt unified titlebar clearance */}
              <div
                aria-hidden
                className="pointer-events-none absolute top-[21px] left-[20px] z-10 flex items-center gap-[8px]"
              >
                <span className="size-[12px] rounded-full bg-[#ff5f57] ring-1 ring-black/10" />
                <span className="size-[12px] rounded-full bg-[#febc2e] ring-1 ring-black/10" />
                <span className="size-[12px] rounded-full bg-[#28c840] ring-1 ring-black/10" />
              </div>
              {/* eslint-disable-next-line @next/next/no-img-element -- static local screenshot */}
              <img
                src="/images/screenshots/launcher-desktop.png"
                alt="WaOS Desktop Launcher running Hummingbird, Ruffle, and Zed"
                width={1440}
                height={960}
                className="block w-full h-auto"
              />
            </div>
            <figcaption className="mt-3 text-center text-xs text-fd-muted-foreground">
              macOS, Windows &amp; Linux · Independent OS windows per app
            </figcaption>
          </figure>
        ) : (
          <figure className="flex flex-col items-center">
            <div className="w-[290px] overflow-hidden rounded-[36px] border-[6px] border-neutral-900/90 bg-white shadow-xl ring-1 ring-black/10 dark:border-neutral-800 dark:ring-white/10">
              {/* eslint-disable-next-line @next/next/no-img-element -- static local screenshot */}
              <img
                src="/images/screenshots/launcher-phone.png"
                alt="WaOS Mobile Deck running Hummingbird, Ruffle, and Zed"
                width={780}
                height={1688}
                className="block w-full h-auto"
              />
            </div>
            <figcaption className="mt-3 text-center text-xs text-fd-muted-foreground">
              iOS tab deck &amp; Android multi-task shell
            </figcaption>
          </figure>
        )}
      </div>
    </div>
  );
}
