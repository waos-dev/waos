import type { BaseLayoutProps } from 'fumadocs-ui/layouts/shared';
import { WaosIcon } from '@/components/waos-icon';
import { appName, docsRoute, repositoryUrl } from './shared';

/** Site navigation: brand icon, Packages, Porting, Docs, Reference, GitHub, and system-aware theme switch. */
export function baseOptions(): BaseLayoutProps {
  return {
    nav: {
      title: (
        <span className="flex items-center gap-2 font-semibold tracking-tight">
          <WaosIcon size={22} />
          {appName}
        </span>
      ),
    },
    links: [
      { text: 'Apps', url: '/#packages' },
      { text: 'Porting', url: `${docsRoute}/porting`, active: 'nested-url' },
      { text: 'Docs', url: docsRoute, active: 'url' },
      { text: 'Reference', url: `${docsRoute}/reference`, active: 'nested-url' },
    ],
    githubUrl: repositoryUrl,
    themeSwitch: { enabled: true },
  };
}
