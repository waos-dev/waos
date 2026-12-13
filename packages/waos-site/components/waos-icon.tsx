import icon from '@/app/icon.svg';

/**
 * WaOS's icon: opposing-phase blue and deep-navy tide waves on a light surface.
 * The drawing is `app/icon.svg`, the browser tab's too, shown as an image so multiple instances
 * on a page never collide on SVG clipPath IDs.
 */
export function WaosIcon({ size, className }: { size: number; className?: string }) {
  // eslint-disable-next-line @next/next/no-img-element -- a vector, which nothing would resize
  return <img src={icon.src} width={size} height={size} alt="WaOS" className={className} />;
}
