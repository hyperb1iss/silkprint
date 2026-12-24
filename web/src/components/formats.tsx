import { guide } from '@/lib/links';
import { Section } from './section';

const FORMATS = [
  {
    command: 'sp README.md',
    name: 'Markdown',
    about:
      "GitHub's flavor with images, Mermaid diagrams, math, alerts, footnotes, and folding sections, set in real type",
  },
  {
    command: 'sp paper.pdf',
    name: 'PDF',
    about:
      'the actual pages, in the colors of your theme or their own, with search, links, and text you can select',
  },
  { command: 'sp https://example.com', name: 'Web pages', about: 'the article, by itself' },
  {
    command: 'sp novel.epub',
    name: 'EPUB',
    about: 'whole books, with covers, chapters, and illustrations',
  },
  {
    command: 'sp minutes.docx',
    name: 'Word',
    about: 'headings, lists, tables, footnotes, and pictures',
  },
  { command: 'sp analysis.ipynb', name: 'Jupyter', about: 'notebooks, with outputs and plots' },
  { command: 'sp numbers.csv', name: 'CSV and TSV', about: 'as tables' },
  { command: 'sp main.rs', name: 'JSON and code', about: 'highlighted, in over 170 languages' },
  { command: 'sp photo.avif', name: 'Images', about: 'PNG, JPEG, SVG, WebP, GIF, AVIF, and more' },
  { command: 'sp docs/', name: 'A folder', about: 'its README, with the files alongside' },
  { command: 'sp gh:ratatui/ratatui', name: 'GitHub', about: 'the README of a repository' },
  { command: 'git diff | sp', name: 'A pipe', about: 'whatever comes down it, as it comes' },
];

export function Formats() {
  return (
    <Section
      id="formats"
      title="give it anything"
      lede={
        <>
          silkprint goes by what a file contains, so a wrong extension or none at all is fine.{' '}
          <a
            href={guide('formats')}
            className="text-sc-fg underline decoration-sc-coral underline-offset-4 hover:text-sc-cyan"
          >
            More about each format
          </a>
        </>
      }
    >
      <dl className="border-b border-sc-line">
        {FORMATS.map(({ command, name, about }) => (
          <div
            key={command}
            className="grid gap-x-8 gap-y-1 border-t border-sc-line py-3.5 md:grid-cols-[17rem_9rem_1fr] md:items-baseline"
          >
            <dt className="contents">
              <code className="font-mono text-sm text-sc-cyan">{command}</code>
              <span className="font-semibold">{name}</span>
            </dt>
            <dd className="text-sm leading-relaxed text-sc-fg-muted md:text-base">{about}</dd>
          </div>
        ))}
      </dl>
    </Section>
  );
}
