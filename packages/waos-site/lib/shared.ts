export const appName = 'WaOS';
export const headline = ['Real desktop apps.', 'On your terms.'] as const;
export const subtitle =
  'Run editors, emulators, and utilities at native speed from a single .wapk file—across macOS, Windows, Linux, iOS, and Android, with permissions you control live.';
export const tagline = headline.join(' ');
export const description = subtitle;

export function siteOrigin(): string {
  return process.env.NEXT_PUBLIC_SITE_URL ?? 'https://waos.app';
}

export const docsRoute = '/docs';
export const repositoryUrl = 'https://github.com/waos-dev/waos';
export const officialSourceOrigin = 'https://list.waos.app';

/** Prompt pointing a coding agent at the WaOS porting & build playbook. */
export function agentPrompt(origin = siteOrigin()): string {
  return `Read ${origin}/agents.md and follow it to port a tool or build an app on WaOS.`;
}
