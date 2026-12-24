const BASE_PATH = process.env.NEXT_PUBLIC_BASE_PATH ?? '';

/**
 * The address of a file in `public/`.
 *
 * Next adds the base path to its own files and to links, but not to the `src`
 * of a plain `<img>` or to `fetch`, and the site lives under `/silkprint`.
 */
export function asset(path: `/${string}`): string {
  return `${BASE_PATH}${path}`;
}
