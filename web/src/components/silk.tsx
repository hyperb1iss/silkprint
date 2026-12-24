'use client';

import { useEffect, useRef } from 'react';

const THREADS = 64;
const STOPS = [
  [225, 53, 255],
  [255, 106, 193],
  [128, 255, 234],
];

function color(position: number): string {
  const [from, to] = position < 0.5 ? [STOPS[0], STOPS[1]] : [STOPS[1], STOPS[2]];
  const part = (position * 2) % 1 || (position === 1 ? 1 : 0);
  return `rgb(${from.map((value, i) => Math.round(value + (to[i] - value) * part)).join()})`;
}

/** The threads of the title in the film, at `time` seconds, drawn up to `reach` of the width. */
function draw(context: CanvasRenderingContext2D, time: number, reach: number) {
  const { clientWidth: width, clientHeight: height } = context.canvas;
  context.clearRect(0, 0, width, height);
  const steps = 120;
  for (let thread = 0; thread < THREADS; thread++) {
    const position = thread / (THREADS - 1);
    context.beginPath();
    for (let step = 0; step <= steps * reach; step++) {
      const x = step / steps;
      const swell = Math.sin(Math.PI * x) ** 0.8;
      const fan =
        (2 * position - 1) *
        Math.cos(Math.PI * (1.5 * x + 0.08 + 0.1 * time)) *
        (0.35 + 0.65 * swell);
      const drift = Math.sin(2 * Math.PI * (1.2 * x + 0.55 * position + 0.12 * time)) * swell;
      context.lineTo(x * width, height * (0.5 + 0.42 * fan + 0.05 * drift));
    }
    const strong = thread % 8 === 0;
    context.strokeStyle = color(position);
    context.globalAlpha = strong ? 0.95 : 0.5;
    context.lineWidth = strong ? 1.6 : 0.8;
    context.stroke();
  }
}

export function Silk({ className }: { className: string }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    const context = canvas?.getContext('2d');
    if (!canvas || !context) return;

    const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
    let start: number | null = null;
    let frame = 0;
    const paint = (now: number) => {
      start ??= now;
      const time = (now - start) / 1000;
      const reach = still ? 1 : 1 - (1 - Math.min(time / 1.6, 1)) ** 3;
      draw(context, time, reach);
      if (!still) frame = requestAnimationFrame(paint);
    };
    const fit = new ResizeObserver(() => {
      canvas.width = canvas.clientWidth * devicePixelRatio;
      canvas.height = canvas.clientHeight * devicePixelRatio;
      context.scale(devicePixelRatio, devicePixelRatio);
      if (still) draw(context, 0, 1);
    });
    // Nothing moves while it can't be seen.
    const visible = new IntersectionObserver(([entry]) => {
      cancelAnimationFrame(frame);
      if (entry.isIntersecting) frame = requestAnimationFrame(paint);
    });
    fit.observe(canvas);
    visible.observe(canvas);
    return () => {
      fit.disconnect();
      visible.disconnect();
      cancelAnimationFrame(frame);
    };
  }, []);

  return <canvas ref={canvasRef} className={className} />;
}
