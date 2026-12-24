import { INSTALLERS } from '@/lib/install';
import { Command } from './command';
import { Film } from './film';
import { Silk } from './silk';

export function Hero() {
  return (
    <section id="top" className="relative overflow-x-clip">
      <div className="mx-auto max-w-[1280px] px-4 pt-14 sm:px-8 md:pt-24">
        <h1 className="text-[2.75rem] leading-[1.02] font-bold sm:text-7xl lg:text-[6.5rem]">
          every document,
          <br />
          beautifully,
          <br />
          in your terminal
        </h1>
        <div className="mt-8 grid grid-cols-1 items-end gap-8 md:mt-10 lg:grid-cols-[1fr_minmax(0,38rem)] lg:gap-16">
          <p className="max-w-[46ch] text-base leading-relaxed text-sc-fg-muted md:text-xl">
            Markdown, PDFs, books, web pages, Word files, notebooks, code. And when you need paper,
            the same document becomes a typeset PDF.
          </p>
          <div>
            <Command>{INSTALLERS[0].command}</Command>
            <p className="mt-3 text-sm text-sc-fg-dim">
              or{' '}
              <a
                href="#paper"
                className="text-sc-fg-muted underline decoration-sc-coral underline-offset-4 hover:text-sc-cyan"
              >
                make a PDF right here in your browser
              </a>
            </p>
          </div>
        </div>
      </div>
      <Silk className="absolute inset-x-0 -mt-4 h-72 w-full md:-mt-10 md:h-[30rem]" />
      <div className="relative mx-auto max-w-[1280px] px-4 pt-32 sm:px-8 md:pt-56">
        <Film />
      </div>
    </section>
  );
}
