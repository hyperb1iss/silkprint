'use client';

import { useEffect, useState } from 'react';

/** A command to paste into a shell, and a button that copies it. */
export function Command({ children }: { children: string }) {
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!copied) return;
    const timeout = setTimeout(() => setCopied(false), 1600);
    return () => clearTimeout(timeout);
  }, [copied]);

  const copy = async () => {
    await navigator.clipboard.writeText(children);
    setCopied(true);
  };

  return (
    <div className="flex min-w-0 items-stretch rounded-lg bg-sc-bg-dark ring-1 ring-sc-line">
      <code className="scrollbar min-w-0 flex-1 overflow-x-auto px-4 py-3 font-mono text-[13px] whitespace-pre text-sc-fg sm:text-sm">
        <span aria-hidden="true" className="text-sc-coral select-none">
          ${' '}
        </span>
        {children}
      </code>
      <button
        type="button"
        onClick={copy}
        aria-label={`Copy ${children}`}
        className="w-18 shrink-0 border-l border-sc-line text-sm font-medium text-sc-cyan transition-colors hover:bg-sc-bg-highlight"
      >
        <span aria-live="polite">{copied ? 'copied' : 'copy'}</span>
      </button>
    </div>
  );
}
