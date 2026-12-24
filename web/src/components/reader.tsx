import { asset } from '@/lib/assets';
import { guide } from '@/lib/links';
import { Code, Section } from './section';

const SHOTS = [
  {
    src: asset('/reader/pdf.webp'),
    alt: 'A PDF in the colors of the theme, with search hits marked',
    title: 'PDFs in the colors of your theme',
    about: (
      <>
        No white flashlight at midnight. Photos keep their colors, and <Code>i</Code> shows the
        original.
      </>
    ),
  },
  {
    src: asset('/reader/book.webp'),
    alt: 'A page of an illustrated EPUB with its color plate',
    title: 'Books, pictures and all',
    about: 'Every document opens where you left it.',
  },
  {
    src: asset('/reader/diagrams.webp'),
    alt: 'A Mermaid diagram and typeset formulas',
    title: 'Diagrams and math, drawn in place',
    about: 'They are drawn in the background and never hold up a key.',
  },
  {
    src: asset('/reader/themes.webp'),
    alt: 'The theme picker, with the document changing behind it',
    title: 'Themes, tried on live',
    about: (
      <>
        Press <Code>t</Code> and arrow through all forty with your document right there.
      </>
    ),
  },
];

const HABITS = [
  {
    title: 'It opens instantly',
    about: 'A short file is on screen in about 50 ms, one of 33,000 lines in about 300.',
  },
  {
    title: 'Links go places',
    about: (
      <>
        Across files, headings, and pages. Click one, or press <Code>f</Code> and a letter.
      </>
    ),
  },
  {
    title: 'It follows your edits',
    about: 'When a file changes on disk, the page keeps your place and marks what changed.',
  },
  {
    title: 'It fits your terminal',
    about:
      'Kitty, Ghostty, WezTerm, iTerm2, and Sixel terminals show everything. The rest show PDFs as text and still look good, down to 16 colors.',
  },
];

const KEYS: [keys: string[], action: string][] = [
  [['j', 'k', 'd', 'u', 'Space'], 'move'],
  [[']]', '[['], 'next, previous heading'],
  [['J', 'K'], 'next, previous PDF page'],
  [['/', 'n', 'N'], 'search, next, previous'],
  [['@'], 'go to a heading or page'],
  [['Ctrl-p'], 'find a file'],
  [['S'], 'search every document here'],
  [['f', 'b'], 'follow a link, go back'],
  [['o', 'e'], 'contents, files'],
  [['p'], 'see it as pages, or as text'],
  [['t'], 'themes'],
  [['?'], 'all the others'],
];

export function Reader() {
  return (
    <Section
      id="reader"
      title="the reader"
      lede={
        <>
          <Code>sp</Code> is <Code>silkprint</Code> with less typing. It opens a full-screen reader
          with real headings, real pages, and a mouse that works. When its output goes into a pipe,
          it writes the styled page and ends.
        </>
      }
    >
      <div className="grid gap-x-8 gap-y-12 md:grid-cols-2">
        {SHOTS.map(({ src, alt, title, about }) => (
          <figure key={src}>
            {/* biome-ignore lint/performance/noImgElement: a static export has no image server */}
            <img
              src={src}
              alt={alt}
              width={1700}
              height={956}
              loading="lazy"
              className="h-auto w-full rounded-lg ring-1 ring-sc-line"
            />
            <figcaption className="mt-4">
              <h3 className="text-lg font-semibold">{title}</h3>
              <p className="mt-1 text-sc-fg-muted">{about}</p>
            </figcaption>
          </figure>
        ))}
      </div>

      <div className="mt-20 grid gap-x-8 gap-y-8 sm:grid-cols-2 lg:grid-cols-4">
        {HABITS.map(({ title, about }) => (
          <div key={title} className="border-t border-sc-purple pt-4">
            <h3 className="font-semibold">{title}</h3>
            <p className="mt-2 text-sm leading-relaxed text-sc-fg-muted">{about}</p>
          </div>
        ))}
      </div>

      <dl className="mt-20 grid gap-x-8 sm:grid-cols-2 lg:grid-cols-3">
        {KEYS.map(([keys, action]) => (
          <div
            key={action}
            className="flex items-center justify-between gap-4 border-t border-sc-line py-3"
          >
            <dt className="flex gap-1.5">
              {keys.map(key => (
                <kbd
                  key={key}
                  className="rounded bg-sc-bg-highlight px-2 py-0.5 font-mono text-[13px] text-sc-cyan"
                >
                  {key}
                </kbd>
              ))}
            </dt>
            <dd className="text-right text-sm text-sc-fg-muted">{action}</dd>
          </div>
        ))}
      </dl>
      <p className="mt-6 text-sm text-sc-fg-dim">
        <a
          href={guide('reader')}
          className="text-sc-fg-muted underline decoration-sc-coral underline-offset-4 hover:text-sc-cyan"
        >
          The whole guide to the reader
        </a>
        , with tabs, settings, and your own key bindings.
      </p>
    </Section>
  );
}
