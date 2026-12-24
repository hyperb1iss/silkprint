import type { ReactNode } from 'react';

/** One part of the page: a heading, a sentence or two, and what it is about. */
export function Section({
  id,
  title,
  lede,
  children,
}: {
  id: string;
  title: string;
  lede: ReactNode;
  children: ReactNode;
}) {
  return (
    <section id={id} className="mx-auto w-full max-w-[1280px] px-4 pt-24 sm:px-8 md:pt-36">
      <h2 className="text-4xl font-bold sm:text-5xl md:text-6xl">{title}</h2>
      <p className="mt-4 mb-10 max-w-[60ch] text-base leading-relaxed text-sc-fg-muted md:mb-14 md:text-lg">
        {lede}
      </p>
      {children}
    </section>
  );
}

export function Code({ children }: { children: ReactNode }) {
  return <code className="font-mono text-[0.92em] text-sc-cyan">{children}</code>;
}
