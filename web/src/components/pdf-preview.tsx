'use client';

import { useEffect, useRef, useState } from 'react';

/** Draws the pages of `pdf` into `host`, one after the other, until `stopped`. */
async function draw(pdf: Uint8Array, host: HTMLElement, stopped: () => boolean) {
  const pdfjs = await import('pdfjs-dist');
  pdfjs.GlobalWorkerOptions.workerSrc = new URL(
    'pdfjs-dist/build/pdf.worker.min.mjs',
    import.meta.url
  ).toString();

  // A copy, because pdf.js hands the bytes to its worker and leaves nothing behind.
  const loading = pdfjs.getDocument({ data: pdf.slice() });
  try {
    const document_ = await loading.promise;
    for (let number = 1; number <= document_.numPages; number++) {
      const page = await document_.getPage(number);
      const { width } = page.getViewport({ scale: 1 });
      const density = Math.max(devicePixelRatio, 1.5);
      const viewport = page.getViewport({ scale: (host.clientWidth / width) * density });
      const canvas = document.createElement('canvas');
      canvas.width = viewport.width;
      canvas.height = viewport.height;
      canvas.className = 'w-full rounded-sm';
      const canvasContext = canvas.getContext('2d');
      if (!canvasContext) throw new Error("This browser can't draw on a canvas");
      await page.render({ canvasContext, viewport }).promise;
      if (stopped()) return;

      // Pages change places one by one, so nothing disappears while typing.
      const before = host.children[number - 1];
      if (before) before.replaceWith(canvas);
      else host.append(canvas);
    }
    while (host.children.length > document_.numPages) host.lastElementChild?.remove();
  } finally {
    await loading.destroy();
  }
}

export function PdfPreview({ pdf, onError }: { pdf: Uint8Array; onError: (why: string) => void }) {
  const hostRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    let timeout: ReturnType<typeof setTimeout> | undefined;
    const observer = new ResizeObserver(() => {
      clearTimeout(timeout);
      timeout = setTimeout(() => setWidth(host.clientWidth), 150);
    });
    setWidth(host.clientWidth);
    observer.observe(host);
    return () => {
      clearTimeout(timeout);
      observer.disconnect();
    };
  }, []);

  useEffect(() => {
    const host = hostRef.current;
    if (!host || width === 0) return;
    let stopped = false;
    draw(pdf, host, () => stopped).catch(error => {
      if (!stopped) onError(String(error?.message ?? error));
    });
    return () => {
      stopped = true;
    };
  }, [pdf, width, onError]);

  return <div ref={hostRef} className="flex flex-col gap-3" />;
}
