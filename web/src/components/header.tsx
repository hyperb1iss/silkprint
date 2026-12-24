import { REPOSITORY } from '@/lib/links';

const LINKS = ['reader', 'paper', 'themes', 'install'];

export function Header() {
  return (
    <header className="sticky top-0 z-50 border-b border-sc-line/60 bg-sc-bg/90 backdrop-blur-sm">
      <div className="mx-auto flex h-14 max-w-[1280px] items-center justify-between px-4 sm:px-8">
        <a href="#top" className="text-lg font-bold tracking-tight">
          silkprint
        </a>
        <nav className="flex items-center gap-4 text-[13px] text-sc-fg-muted sm:gap-7 sm:text-sm">
          {LINKS.map(link => (
            <a key={link} href={`#${link}`} className="transition-colors hover:text-sc-cyan">
              {link}
            </a>
          ))}
          <a href={REPOSITORY} className="transition-colors hover:text-sc-cyan">
            GitHub
          </a>
        </nav>
      </div>
    </header>
  );
}
