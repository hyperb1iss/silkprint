import { asset } from './assets';
import { reportStalePage } from './stale-page';

export interface ThemeInfo {
  name: string;
  variant: 'light' | 'dark';
  description: string;
  family: string;
  printSafe: boolean;
  colors: { bg: string; fg: string; accent: string };
}

const ENGINE = asset(`/wasm/silkprint_wasm_bg.wasm?v=${process.env.NEXT_PUBLIC_ENGINE_VERSION}`);

const FONTS = [
  'inter/Inter-Regular.ttf',
  'inter/Inter-Medium.ttf',
  'inter/Inter-SemiBold.ttf',
  'inter/Inter-Bold.ttf',
  'inter/Inter-Italic.ttf',
  'inter/Inter-BoldItalic.ttf',
  'source-serif/SourceSerif4-Regular.ttf',
  'source-serif/SourceSerif4-Italic.ttf',
  'source-serif/SourceSerif4-SemiBold.ttf',
  'source-serif/SourceSerif4-Bold.ttf',
  'source-serif/SourceSerif4-BoldItalic.ttf',
  'jetbrains-mono/JetBrainsMono-Regular.ttf',
  'jetbrains-mono/JetBrainsMono-Italic.ttf',
  'jetbrains-mono/JetBrainsMono-Bold.ttf',
  'jetbrains-mono/JetBrainsMono-BoldItalic.ttf',
  'NewCMMath-Book.otf',
];

/** As large as the engine and all other fonts together, so it waits until a document needs it. */
const EMOJI_FONT = 'noto-emoji/NotoColorEmoji.ttf';
/** Emoji themselves, shortcodes, and alerts, which have an icon in their title. */
const EMOJI =
  /(?![©®™])[\p{Extended_Pictographic}\p{Regional_Indicator}]|\uFE0F|:[\w+-]+:|\[!\w+\]/u;

/** Runs `load` the first time only, and again after a failure. */
function once<T>(load: () => Promise<T>): () => Promise<T> {
  let result: Promise<T> | null = null;
  return () => {
    result ??= load().catch(error => {
      result = null;
      throw error;
    });
    return result;
  };
}

async function download(url: string): Promise<Response> {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`Couldn't download ${url}: ${response.status} ${response.statusText}`);
  }
  return response;
}

async function downloadFont(path: string): Promise<Uint8Array> {
  const response = await download(asset(`/fonts/${path}`));
  return new Uint8Array(await response.arrayBuffer());
}

const engine = once(async () => {
  const [wasm, module_or_path] = await Promise.all([
    import('./wasm/silkprint_wasm'),
    download(ENGINE),
  ]);
  try {
    await wasm.default({ module_or_path });
  } catch (error) {
    // The engine and the code that calls it come from different builds.
    if (error instanceof WebAssembly.LinkError) reportStalePage();
    throw error;
  }
  return wasm;
});

const engineWithFonts = once(async () => {
  const [wasm, fonts] = await Promise.all([engine(), Promise.all(FONTS.map(downloadFont))]);
  for (const font of fonts) wasm.register_font(font);
  return wasm;
});

const emojiFont = once(async () => {
  const [wasm, font] = await Promise.all([engineWithFonts(), downloadFont(EMOJI_FONT)]);
  wasm.register_font(font);
});

/** Downloads the engine and its fonts, so that the first render only has to render. */
export async function preloadEngine(): Promise<void> {
  await engineWithFonts();
}

/** Turns Markdown into the bytes of a PDF, with a built-in theme. */
export async function renderPdf(markdown: string, theme: string): Promise<Uint8Array> {
  const wasm = await engineWithFonts();
  if (EMOJI.test(markdown)) {
    // Without the font, emoji come out as boxes and the rest is still right.
    await emojiFont().catch(error => console.warn(error));
  }
  return wasm.render_pdf(markdown, theme);
}

export async function listThemesDetailed(): Promise<ThemeInfo[]> {
  const wasm = await engine();
  return wasm.list_themes_structured() as ThemeInfo[];
}
