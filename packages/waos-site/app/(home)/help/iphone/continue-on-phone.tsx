'use client';

import { useVisitorPlatform } from '@/lib/use-visitor-platform';

/**
 * For a visitor on a computer, a QR code of this page, to carry on the steps on their iPhone or
 * iPad; nothing on a phone or tablet, which is where the steps are done.
 */
export function ContinueOnPhone() {
  const visitor = useVisitorPlatform();
  if (visitor === 'ios' || visitor === 'android' || visitor === 'other') return null;
  return (
    <div className="mt-12 flex items-center gap-5 rounded-xl border border-fd-border p-5">
      {/* Black on white, whatever the theme: what a camera reads. */}
      <img src="/help/iphone-qr.svg" alt="" width={112} height={112} className="rounded-md bg-white" />
      <p className="text-sm text-fd-muted-foreground">
        On a computer? Scan this with your iPhone or iPad to follow these steps there.
      </p>
    </div>
  );
}
