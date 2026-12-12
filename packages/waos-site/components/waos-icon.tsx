import icon from '@/app/icon.svg';

/**
 * WaOS's icon: a single sweeping ink-to-blue wave rising inside a porcelain tile.
 * The drawing is `app/icon.svg`, the browser tab's too, shown as an image so multiple instances
 * on a page never collide on SVG gradient IDs.
 */
export function WaosIcon({ size, className }: { size: number; className?: string }) {
  // eslint-disable-next-line @next/next/no-img-element -- a vector, which nothing would resize
  return <img src={icon.src} width={size} height={size} alt="WaOS" className={className} />;
}
