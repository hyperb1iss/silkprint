import { asset } from '@/lib/assets';
import type { Theme } from '@/lib/themes';

/** Light and dark pages in turn. */
function alternate(themes: Theme[]): Theme[] {
  const light = themes.filter(theme => theme.light);
  const dark = themes.filter(theme => !theme.light);
  return Array.from({ length: Math.max(light.length, dark.length) }, (_, i) => [light[i], dark[i]])
    .flat()
    .filter(Boolean);
}

export function ThemeWall({
  themes,
  active,
  onPick,
}: {
  themes: Theme[];
  active: string;
  onPick: (name: string) => void;
}) {
  return (
    <ul className="grid grid-cols-4 gap-x-3 gap-y-4 sm:grid-cols-5 sm:gap-x-5 sm:gap-y-7 lg:grid-cols-8">
      {alternate(themes).map(({ name }) => (
        <li key={name}>
          <button
            type="button"
            onClick={() => onPick(name)}
            aria-pressed={name === active}
            className="group block w-full text-left"
          >
            {/* biome-ignore lint/performance/noImgElement: a static export has no image server */}
            <img
              src={asset(`/themes/${name}.webp`)}
              alt=""
              width={480}
              height={599}
              loading="lazy"
              className="h-auto w-full rounded ring-1 ring-sc-line transition-transform duration-200 group-hover:-translate-y-1 group-hover:ring-sc-cyan group-aria-pressed:ring-2 group-aria-pressed:ring-sc-purple"
            />
            <span className="mt-2 block font-mono text-[11px] leading-tight text-sc-fg-dim group-hover:text-sc-cyan group-aria-pressed:text-sc-fg">
              {name}
            </span>
          </button>
        </li>
      ))}
    </ul>
  );
}
