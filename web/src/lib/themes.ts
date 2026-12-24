import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

export interface Theme {
  name: string;
  family: string;
  light: boolean;
  printSafe: boolean;
}

/** Reads the built-in themes from the repository while the site is being built. */
export function builtInThemes(): Theme[] {
  const root = join(process.cwd(), '../themes');
  return readdirSync(root, { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .flatMap(({ name: family }) =>
      readdirSync(join(root, family))
        .filter(file => file.endsWith('.toml'))
        .map(file => {
          const toml = readFileSync(join(root, family, file), 'utf8');
          return {
            name: file.replace('.toml', ''),
            family,
            light: /^variant\s*=\s*"light"/m.test(toml),
            printSafe: /^print_safe\s*=\s*true/m.test(toml),
          };
        })
    )
    .sort((a, b) => a.family.localeCompare(b.family) || a.name.localeCompare(b.name));
}
