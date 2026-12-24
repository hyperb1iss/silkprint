'use client';

import { useEffect, useRef, useState } from 'react';
import { asset } from '@/lib/assets';

const CHAPTERS = [
  { at: 0, name: 'Markdown', about: 'pictures, diagrams, and math' },
  { at: 10.8, name: 'PDFs', about: 'searchable, in your theme' },
  { at: 22.8, name: 'books', about: 'with their illustrations' },
  { at: 33.9, name: '40 themes', about: 'tried on live' },
  { at: 46.2, name: 'paper', about: 'typeset, from the same page' },
];
/** The last seconds lead back to the first picture, so the film can loop. */
const LOOPS_AT = 56.4;

export function Film() {
  const videoRef = useRef<HTMLVideoElement>(null);
  const [chapter, setChapter] = useState(0);
  const [playing, setPlaying] = useState(false);

  useEffect(() => {
    const video = videoRef.current;
    if (!video || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    // Browsers only start a film on their own when it is silent.
    video.muted = true;
    video.play().catch(() => {});
  }, []);

  const follow = () => {
    const time = videoRef.current?.currentTime ?? 0;
    setChapter(time >= LOOPS_AT ? 0 : CHAPTERS.findLastIndex(({ at }) => time >= at));
  };

  const goTo = (at: number) => {
    const video = videoRef.current;
    if (!video) return;
    video.currentTime = at;
    video.play().catch(() => {});
  };

  const toggle = () => {
    const video = videoRef.current;
    if (video?.paused) video.play().catch(() => {});
    else video?.pause();
  };

  return (
    <figure>
      <video
        ref={videoRef}
        className="aspect-video w-full rounded-lg ring-1 ring-sc-line sm:rounded-xl"
        src={asset('/film/silkprint.mp4')}
        poster={asset('/film/poster.webp')}
        width={1600}
        height={900}
        loop
        muted
        playsInline
        preload="metadata"
        onTimeUpdate={follow}
        onPlay={() => setPlaying(true)}
        onPause={() => setPlaying(false)}
        aria-label="silkprint reading Markdown, a PDF, and an illustrated book, trying on themes, and writing a PDF"
      />
      <figcaption className="mt-4 flex items-start gap-4">
        <button
          type="button"
          onClick={toggle}
          aria-label={playing ? 'Pause the film' : 'Play the film'}
          className="mt-0.5 grid size-8 shrink-0 place-items-center rounded-md text-sc-fg-muted ring-1 ring-sc-line transition-colors hover:text-sc-cyan"
        >
          <svg aria-hidden="true" viewBox="0 0 16 16" className="size-3.5" fill="currentColor">
            <path d={playing ? 'M3 2h3.5v12H3zM9.5 2H13v12H9.5z' : 'M4 2l10 6-10 6z'} />
          </svg>
        </button>
        <div className="flex flex-1 justify-between gap-3 sm:grid sm:grid-cols-5 sm:gap-4">
          {CHAPTERS.map(({ at, name, about }, i) => (
            <button
              key={name}
              type="button"
              onClick={() => goTo(at)}
              aria-current={i === chapter}
              className="group border-t border-sc-line pt-2 text-left text-[13px] aria-[current=true]:border-sc-cyan sm:text-sm"
            >
              <span className="block font-semibold text-sc-fg-muted transition-colors group-hover:text-sc-cyan group-aria-[current=true]:text-sc-cyan">
                {name}
              </span>
              <span className="hidden text-sc-fg-dim lg:block">{about}</span>
            </button>
          ))}
        </div>
      </figcaption>
    </figure>
  );
}
