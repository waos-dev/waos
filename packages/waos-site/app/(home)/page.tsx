import Link from 'next/link';
import { ArrowRight, Cpu, Layers, Package, ShieldCheck } from 'lucide-react';
import { CopyCommand } from '@/components/copy-command';
import { HeroDownload } from '@/components/hero-download';
import { PackageCatalog } from '@/components/package-catalog';
import { ShellPreview } from '@/components/shell-preview';
import { WaosIcon } from '@/components/waos-icon';
import { loadCatalog } from '@/lib/catalog';
import { agentPrompt, docsRoute, headline, repositoryUrl, siteOrigin, subtitle } from '@/lib/shared';
import { guideTopics } from '@/lib/source';

const pillars = [
  {
    icon: ShieldCheck,
    title: 'Live permissions',
    body: 'Grant a folder or capability on demand. Revoke it anytime without restarting.',
  },
  {
    icon: Cpu,
    title: 'Native speed',
    body: 'Hardware WebGPU, real OS windows, and AOT-compiled WebAssembly.',
  },
  {
    icon: Layers,
    title: 'One .wapk file',
    body: 'The same package runs on desktop and mobile—no installers, no leftover files.',
  },
  {
    icon: Package,
    title: 'Open distribution',
    body: 'Install from list.waos.app, a local .wapk, or any github.com/owner/repo.',
  },
] as const;

const docLinks = [
  { name: 'Start', text: 'Run components, pack .wapk files, and subscribe to sources.', url: `${docsRoute}/start` },
  { name: 'Concepts', text: 'Namespaces, capabilities, and publisher-path IDs.', url: `${docsRoute}/concepts` },
  { name: 'Porting', text: 'Port Rust CLI tools and desktop GUI apps to WaOS.', url: `${docsRoute}/porting` },
  { name: 'WIT Reference', text: 'Auto-generated wasdk:* and waos:* interfaces.', url: `${docsRoute}/reference` },
] as const;

const quickstartSnippet = [
  'waos install ripgrep',
  'waos run rg --ro /work=. -- "TODO" /work',
  'waos --open ruffle',
];

export default async function HomePage() {
  const packages = await loadCatalog();
  const topics = guideTopics();
  const prompt = agentPrompt(siteOrigin());

  return (
    <main className="flex flex-1 flex-col overflow-x-clip">
      {/* 1. Hero + Real Shell Preview */}
      <section className="mx-auto w-full max-w-[1040px] px-6 pt-14 pb-20 sm:pt-20 sm:pb-24">
        <div className="mx-auto flex max-w-[660px] flex-col items-center text-center">
          <WaosIcon size={52} className="rounded-[12px] shadow-sm" />
          <h1 className="mt-5 text-4xl leading-[1.08] font-semibold tracking-tight sm:text-6xl">
            {headline[0]}
            <br />
            <span className="text-fd-muted-foreground">{headline[1]}</span>
          </h1>
          <p className="mt-4 text-base leading-relaxed text-fd-muted-foreground sm:text-lg">{subtitle}</p>
          <HeroDownload startUrl={`${docsRoute}/start`} />
        </div>

        <ShellPreview />
      </section>

      {/* 2. Apps & Packages (front and center for users) */}
      <section id="packages" className="scroll-mt-16 border-t">
        <div className="mx-auto w-full max-w-[1040px] px-6 py-16 sm:py-20">
          <div className="flex flex-col gap-2 sm:flex-row sm:items-end sm:justify-between">
            <div>
              <h2 className="text-2xl font-semibold tracking-tight sm:text-3xl">Apps &amp; packages</h2>
              <p className="mt-1.5 text-sm text-fd-muted-foreground">
                Editors, emulators, and CLI tools—sandboxed by default, clean removal.
              </p>
            </div>
            <Link
              href={`${docsRoute}/porting`}
              className="inline-flex items-center gap-1.5 text-sm font-medium text-fd-primary underline-offset-4 hover:underline"
            >
              Port an app
              <ArrowRight aria-hidden className="size-4" />
            </Link>
          </div>

          <div className="mt-7">
            <PackageCatalog packages={packages} />
          </div>
        </div>
      </section>

      {/* 3. Value Proposition (why users choose WaOS) */}
      <section className="border-t">
        <div className="mx-auto w-full max-w-[1040px] px-6 py-16 sm:py-20">
          <div className="max-w-[660px]">
            <h2 className="text-2xl font-semibold tracking-tight sm:text-3xl">
              Software shouldn&apos;t own your machine.
            </h2>
            <p className="mt-2 text-sm text-fd-muted-foreground sm:text-base">
              Native performance, live-revocable permissions, zero lock-in.
            </p>
          </div>
          <div className="mt-8 grid gap-px overflow-hidden rounded-xl border bg-fd-border sm:grid-cols-2 lg:grid-cols-4">
            {pillars.map(({ icon: Icon, title, body }) => (
              <div key={title} className="bg-fd-card p-6">
                <Icon aria-hidden className="size-5 text-fd-primary" strokeWidth={1.75} />
                <h3 className="mt-3.5 text-sm font-semibold tracking-tight">{title}</h3>
                <p className="mt-1.5 text-xs leading-relaxed text-fd-muted-foreground">{body}</p>
              </div>
            ))}
          </div>
        </div>
      </section>

      {/* 4. Developers & Coding Agents */}
      <section className="border-t">
        <div className="mx-auto w-full max-w-[1040px] px-6 py-16 sm:py-20">
          <div className="grid gap-10 lg:grid-cols-12">
            <div className="min-w-0 lg:col-span-6">
              <h2 className="text-2xl font-semibold tracking-tight sm:text-3xl">One CLI. Agent-ready.</h2>
              <p className="mt-2.5 text-sm leading-relaxed text-fd-muted-foreground">
                Run headless tools, open GUI apps, or hand{' '}
                <a href="/agents.md" className="font-mono text-fd-primary hover:underline">
                  /agents.md
                </a>{' '}
                to your coding agent to port and verify new packages automatically.
              </p>

              <div className="mt-5 overflow-hidden rounded-xl border bg-fd-card">
                <pre className="overflow-x-auto px-4 py-3.5 font-mono text-xs leading-6 text-fd-foreground">
                  {quickstartSnippet.map((line) => (
                    <div key={line}>
                      <span className="select-none text-fd-muted-foreground">$ </span>
                      {line}
                    </div>
                  ))}
                </pre>
              </div>

              <div className="mt-4">
                <CopyCommand command={prompt} label="Copy agent prompt" compact />
              </div>

              <div className="mt-3.5 flex flex-wrap gap-x-5 gap-y-2 text-xs font-medium">
                <a href="/agents.md" className="text-fd-primary hover:underline">
                  /agents.md
                </a>
                <a href="/llms.txt" className="text-fd-primary hover:underline">
                  /llms.txt
                </a>
                <Link href={`${docsRoute}/porting/cli`} className="text-fd-muted-foreground hover:text-fd-foreground">
                  CLI porting guide
                </Link>
                <Link href={`${docsRoute}/porting/ruffle`} className="text-fd-muted-foreground hover:text-fd-foreground">
                  Ruffle case study
                </Link>
              </div>
            </div>

            <div className="min-w-0 lg:col-span-6">
              <h3 className="text-sm font-semibold tracking-tight">Documentation</h3>
              <ul className="mt-3.5 grid gap-3 sm:grid-cols-2">
                {docLinks.map((item) => (
                  <li
                    key={item.url}
                    className="rounded-xl border bg-fd-card p-4 transition-colors hover:border-fd-primary/40"
                  >
                    <Link href={item.url} className="group block">
                      <span className="inline-flex items-center gap-1 text-sm font-semibold text-fd-foreground group-hover:text-fd-primary">
                        {item.name}
                        <ArrowRight aria-hidden className="size-3.5 transition-transform group-hover:translate-x-0.5" />
                      </span>
                      <p className="mt-1 text-xs leading-relaxed text-fd-muted-foreground">{item.text}</p>
                    </Link>
                  </li>
                ))}
              </ul>

              {topics.length > 0 && (
                <div className="mt-5">
                  <p className="text-xs font-medium text-fd-muted-foreground">Platform capabilities</p>
                  <div className="mt-2 flex flex-wrap gap-1.5">
                    {topics.map((topic) => (
                      <Link
                        key={topic.url}
                        href={topic.url}
                        className="rounded-md border bg-fd-background px-2.5 py-1 text-xs text-fd-muted-foreground transition-colors hover:border-fd-primary/40 hover:text-fd-foreground"
                      >
                        {topic.name}
                      </Link>
                    ))}
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>
      </section>

      {/* Footer */}
      <footer className="border-t">
        <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-3 px-6 py-8 text-xs text-fd-muted-foreground sm:flex-row sm:items-center sm:justify-between">
          <div className="flex items-center gap-2 font-medium text-fd-foreground">
            <WaosIcon size={18} />
            <span>WaOS</span>
          </div>
          <nav className="flex flex-wrap items-center gap-x-5 gap-y-2">
            <Link href={docsRoute} className="hover:text-fd-foreground">
              Docs
            </Link>
            <Link href={`${docsRoute}/porting`} className="hover:text-fd-foreground">
              Porting
            </Link>
            <Link href={`${docsRoute}/reference`} className="hover:text-fd-foreground">
              Reference
            </Link>
            <a href="/agents.md" className="hover:text-fd-foreground">
              agents.md
            </a>
            <a href="/llms.txt" className="hover:text-fd-foreground">
              llms.txt
            </a>
            <a href={repositoryUrl} target="_blank" rel="noreferrer" className="hover:text-fd-foreground">
              GitHub
            </a>
          </nav>
        </div>
      </footer>
    </main>
  );
}
