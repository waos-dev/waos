export const appName = 'WaOS';
export const headline = ['Run anywhere.', 'Own your permissions.'] as const;
export const subtitle =
  'One portable app across macOS, Windows, Linux, iOS, and Android—native speed, no installers, and no app store gatekeepers.';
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
