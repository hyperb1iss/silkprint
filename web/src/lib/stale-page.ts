/** Dispatched on `window` when the page and the files on the server don't fit together. */
const STALE_EVENT = 'silkprint:stale';

/**
 * Reloads a page that is older than the site.
 *
 * Every deploy deletes the scripts of the one before, so a page from the
 * browser's cache or a restored tab asks for files that are gone. Reloading
 * fetches the current page. It happens at most once a minute, because a file
 * that is really missing would otherwise reload the page forever.
 *
 * This is a string that goes into the page itself: it has to work when none of
 * the site's scripts load.
 */
export const RELOAD_STALE_PAGE = `(() => {
  const reload = () => {
    try {
      const last = Number(sessionStorage.getItem('${STALE_EVENT}'));
      if (Date.now() - last < 60000) return;
      sessionStorage.setItem('${STALE_EVENT}', String(Date.now()));
    } catch {
      return;
    }
    location.reload();
  };
  addEventListener('error', event => {
    if (event.target instanceof HTMLScriptElement) reload();
  }, true);
  addEventListener('${STALE_EVENT}', reload);
})()`;

export function reportStalePage() {
  window.dispatchEvent(new Event(STALE_EVENT));
}
