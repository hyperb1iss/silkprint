import { REPOSITORY } from '@/lib/links';

export function Footer() {
  return (
    <footer className="mt-24 border-t border-sc-line md:mt-36">
      <div className="mx-auto flex max-w-[1280px] flex-wrap items-center justify-between gap-x-8 gap-y-3 px-4 py-10 text-sm text-sc-fg-dim sm:px-8">
        <p>
          Built with obsession by{' '}
          <a href="https://hyperbliss.tech" className="text-sc-fg-muted hover:text-sc-cyan">
            Hyperbliss Technologies
          </a>
        </p>
        <p className="flex gap-6">
          <a href={REPOSITORY} className="text-sc-fg-muted hover:text-sc-cyan">
            GitHub
          </a>
          <a href={`${REPOSITORY}/issues`} className="text-sc-fg-muted hover:text-sc-cyan">
            Issues
          </a>
          <a
            href={`${REPOSITORY}/blob/main/LICENSE`}
            className="text-sc-fg-muted hover:text-sc-cyan"
          >
            Apache 2.0
          </a>
        </p>
      </div>
    </footer>
  );
}
