import { INSTALLERS } from '@/lib/install';
import { guide, REPOSITORY } from '@/lib/links';
import { Command } from './command';
import { Code, Section } from './section';

const GUIDES = [
  ['reader', 'The reader', 'keys, PDFs, files and tabs, settings'],
  ['formats', 'Formats', 'what to expect from each kind of document'],
  ['pdf', 'Making PDFs', 'front matter, options, printing'],
  ['themes', 'Themes', 'the gallery, and writing your own'],
];

export function Install() {
  return (
    <Section
      id="install"
      title="install it"
      lede={
        <>
          One binary with the fonts inside, and <Code>sp</Code> next to it. Then point{' '}
          <Code>sp</Code> at the nearest document.
        </>
      }
    >
      <ul className="max-w-[68rem] space-y-5">
        {INSTALLERS.map(({ name, command, note }) => (
          <li
            key={name}
            className="grid grid-cols-1 gap-2 lg:grid-cols-[9rem_1fr] lg:items-center lg:gap-8"
          >
            <div>
              <h3 className="font-semibold">{name}</h3>
              <p className="text-sm text-sc-fg-dim">{note}</p>
            </div>
            <Command>{command}</Command>
          </li>
        ))}
      </ul>
      <p className="mt-8 text-sm text-sc-fg-muted">
        Packages for Debian and Fedora, and archives for everything else, are with the{' '}
        <a
          href={`${REPOSITORY}/releases/latest`}
          className="text-sc-fg underline decoration-sc-coral underline-offset-4 hover:text-sc-cyan"
        >
          latest release
        </a>
        .
      </p>
      <div className="mt-20 grid gap-x-8 gap-y-8 sm:grid-cols-2 lg:grid-cols-4">
        {GUIDES.map(([name, title, about]) => (
          <a key={name} href={guide(name)} className="group border-t border-sc-purple pt-4">
            <h3 className="font-semibold transition-colors group-hover:text-sc-cyan">{title}</h3>
            <p className="mt-2 text-sm leading-relaxed text-sc-fg-muted">{about}</p>
          </a>
        ))}
      </div>
    </Section>
  );
}
