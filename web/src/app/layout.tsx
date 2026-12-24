import type { Metadata, Viewport } from 'next';
import { Inter, JetBrains_Mono } from 'next/font/google';
import { asset } from '@/lib/assets';
import { RELOAD_STALE_PAGE } from '@/lib/stale-page';
import './globals.css';

const inter = Inter({
  variable: '--font-inter',
  subsets: ['latin'],
  display: 'swap',
});

const jetbrainsMono = JetBrains_Mono({
  variable: '--font-jetbrains-mono',
  subsets: ['latin'],
  display: 'swap',
});

export const viewport: Viewport = {
  width: 'device-width',
  initialScale: 1,
};

const SITE = 'https://hyperb1iss.github.io';
const TITLE = 'silkprint: every document, beautifully, in your terminal';
const DESCRIPTION =
  'Read Markdown, PDFs, books, web pages, Word files, notebooks, and code in your terminal, in 40 themes. When you need paper, the same document becomes a typeset PDF.';

export const metadata: Metadata = {
  metadataBase: new URL(SITE),
  title: TITLE,
  description: DESCRIPTION,
  authors: [{ name: 'Hyperbliss Technologies', url: 'https://hyperbliss.tech' }],
  openGraph: {
    title: TITLE,
    description: DESCRIPTION,
    url: asset('/'),
    siteName: 'silkprint',
    type: 'website',
    locale: 'en_US',
    images: [{ url: asset('/card.png'), width: 1200, height: 630, alt: TITLE }],
  },
  twitter: {
    card: 'summary_large_image',
    title: TITLE,
    description: DESCRIPTION,
    images: [asset('/card.png')],
  },
  robots: {
    index: true,
    follow: true,
  },
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html
      lang="en"
      className={`${inter.variable} ${jetbrainsMono.variable} scheme-dark antialiased`}
    >
      <head>
        {/* biome-ignore lint/security/noDangerouslySetInnerHtml: a constant of ours */}
        <script dangerouslySetInnerHTML={{ __html: RELOAD_STALE_PAGE }} />
      </head>
      <body>{children}</body>
    </html>
  );
}
