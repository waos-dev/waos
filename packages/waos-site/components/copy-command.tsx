'use client';

import { Check, Copy } from 'lucide-react';
import { useCopyButton } from 'fumadocs-ui/utils/use-copy-button';

interface CopyCommandProps {
  command: string;
  label?: string;
  compact?: boolean;
  className?: string;
}

/**
 * Minimal monospace command container with a single quiet copy button.
 */
export function CopyCommand({ command, label = 'Copy command', compact = false, className = '' }: CopyCommandProps) {
  const [copied, copy] = useCopyButton(() => navigator.clipboard.writeText(command));

  return (
    <div
      className={`flex min-w-0 max-w-full items-center justify-between gap-2 rounded-lg border bg-fd-background font-mono text-fd-foreground ${
        compact ? 'px-2.5 py-1.5 text-xs' : 'px-3.5 py-2.5 text-sm'
      } ${className}`}
    >
      <code className="min-w-0 flex-1 truncate">{command}</code>
      <button
        type="button"
        onClick={copy}
        aria-label={copied ? 'Copied' : label}
        title={copied ? 'Copied' : label}
        className="inline-flex shrink-0 items-center gap-1 rounded-md p-1 text-fd-muted-foreground transition-colors hover:bg-fd-accent hover:text-fd-foreground"
      >
        {copied ? <Check aria-hidden className="size-3.5" /> : <Copy aria-hidden className="size-3.5" />}
      </button>
    </div>
  );
}
