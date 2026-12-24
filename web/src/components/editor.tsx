'use client';

import { type ChangeEvent, useEffect, useRef, useState } from 'react';
import { SAMPLE } from '@/lib/sample';
import type { Theme } from '@/lib/themes';
import { PdfPreview } from './pdf-preview';

type Engine = typeof import('@/lib/silkprint');

const PANE = 'h-[26rem] md:h-[34rem] lg:h-[44rem]';
const BAR = 'flex h-12 items-center justify-between gap-3 border-b border-sc-line px-4 text-sm';

/** Loads the engine once the editor is less than a screen away. */
function useEngine() {
  const [near, setNear] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [engine, setEngine] = useState<Engine | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const placeRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!placeRef.current) return;
    const observer = new IntersectionObserver(
      ([entry]) => {
        if (entry.isIntersecting) setNear(true);
      },
      { rootMargin: '100% 0px' }
    );
    observer.observe(placeRef.current);
    return () => observer.disconnect();
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: another attempt starts over
  useEffect(() => {
    if (!near) return;
    let cancelled = false;
    setFailure(null);
    (async () => {
      const silkprint = await import('@/lib/silkprint');
      await silkprint.preloadEngine();
      if (!cancelled) setEngine(silkprint);
    })().catch(error => {
      if (!cancelled) setFailure(String(error?.message ?? error));
    });
    return () => {
      cancelled = true;
    };
  }, [near, attempt]);

  return { placeRef, engine, failure, retry: () => setAttempt(n => n + 1) };
}

export function Editor({
  theme,
  themes,
  onTheme,
}: {
  theme: string;
  themes: Theme[];
  onTheme: (name: string) => void;
}) {
  const { placeRef, engine, failure, retry } = useEngine();
  const [name, setName] = useState('tea.md');
  const [markdown, setMarkdown] = useState(SAMPLE);
  const [pdf, setPdf] = useState<Uint8Array | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!engine) return;
    let cancelled = false;
    const timeout = setTimeout(async () => {
      try {
        const bytes = await engine.renderPdf(markdown, theme);
        if (cancelled) return;
        setPdf(bytes);
        setProblem(null);
      } catch (error) {
        if (!cancelled) setProblem(error instanceof Error ? error.message : String(error));
      }
    }, 250);
    return () => {
      cancelled = true;
      clearTimeout(timeout);
    };
  }, [engine, markdown, theme]);

  const open = async (event: ChangeEvent<HTMLInputElement>) => {
    const input = event.target;
    const file = input.files?.[0];
    if (!file) return;
    setName(file.name);
    setMarkdown(await file.text());
    input.value = '';
  };

  const download = () => {
    if (!pdf) return;
    const url = URL.createObjectURL(new Blob([pdf.slice()], { type: 'application/pdf' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = `${name.replace(/\.\w+$/, '')}.pdf`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  const families = [...new Set(themes.map(({ family }) => family))];

  return (
    <div
      id="editor"
      ref={placeRef}
      className="grid overflow-hidden rounded-lg bg-sc-bg-dark ring-1 ring-sc-line sm:rounded-xl lg:grid-cols-2"
    >
      <div className="flex min-w-0 flex-col border-b border-sc-line lg:border-r lg:border-b-0">
        <div className={BAR}>
          <span className="truncate font-mono text-sc-fg-muted">{name}</span>
          <button
            type="button"
            onClick={() => fileRef.current?.click()}
            className="shrink-0 text-sc-cyan hover:text-sc-fg"
          >
            Open a file
          </button>
          <input
            ref={fileRef}
            type="file"
            accept=".md,.markdown,.txt"
            onChange={open}
            className="hidden"
          />
        </div>
        <textarea
          value={markdown}
          onChange={event => setMarkdown(event.target.value)}
          aria-label="Markdown"
          spellCheck={false}
          className={`${PANE} scrollbar resize-none bg-transparent p-4 font-mono text-base leading-relaxed text-sc-fg focus:outline-none sm:text-sm`}
        />
      </div>

      <div className="flex min-w-0 flex-col">
        <div className={BAR}>
          <select
            value={theme}
            onChange={event => onTheme(event.target.value)}
            aria-label="Theme"
            className="min-w-0 rounded bg-sc-bg-highlight px-2 py-1 font-mono text-sc-fg"
          >
            {families.map(family => (
              <optgroup key={family} label={family}>
                {themes
                  .filter(option => option.family === family)
                  .map(option => (
                    <option key={option.name}>{option.name}</option>
                  ))}
              </optgroup>
            ))}
          </select>
          <span className="mr-auto hidden text-sc-fg-dim sm:block">
            {themes.find(option => option.name === theme)?.printSafe && 'safe to print'}
          </span>
          <button
            type="button"
            onClick={download}
            disabled={!pdf}
            className="shrink-0 rounded bg-sc-purple px-3 py-1 font-semibold text-sc-bg transition-colors hover:bg-sc-cyan disabled:opacity-40"
          >
            Download PDF
          </button>
        </div>
        {problem && (
          <p role="alert" className="border-b border-sc-line px-4 py-2 text-sm text-sc-error">
            {problem}
          </p>
        )}
        <div className={`${PANE} scrollbar overflow-y-scroll p-3`}>
          {pdf ? (
            <PdfPreview pdf={pdf} onError={setProblem} />
          ) : (
            <div className="grid h-full place-content-center justify-items-center gap-4 text-center text-sm text-sc-fg-muted">
              {failure ? (
                <>
                  <p>The engine didn't load.</p>
                  <p className="max-w-sm text-sc-fg-dim">{failure}</p>
                  <button
                    type="button"
                    onClick={retry}
                    className="rounded bg-sc-bg-highlight px-4 py-2 text-sc-cyan hover:text-sc-fg"
                  >
                    Retry
                  </button>
                </>
              ) : (
                <p>Loading the engine, about 14 MB</p>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
