'use client';

import { useState } from 'react';
import type { Theme } from '@/lib/themes';
import { Editor } from './editor';
import { Code, Section } from './section';
import { ThemeWall } from './theme-wall';

/** The editor and the wall of themes, which share the theme that was picked. */
export function Paper({ themes }: { themes: Theme[] }) {
  const [theme, setTheme] = useState('silkcircuit-dawn');

  const pick = (name: string) => {
    setTheme(name);
    document.getElementById('editor')?.scrollIntoView({ block: 'center' });
  };

  return (
    <>
      <Section
        id="paper"
        title="and on paper"
        lede={
          <>
            Add <Code>-o report.pdf</Code>, and what you were reading becomes a PDF: real
            typography, a table of contents, links that work, and the same theme. Here is that
            engine, running in your browser. What you write stays there.
          </>
        }
      >
        <Editor theme={theme} themes={themes} onTheme={setTheme} />
      </Section>
      <Section
        id="themes"
        title="forty themes"
        lede={
          <>
            For the terminal and for paper alike. Click one to set your page above in it, or press{' '}
            <Code>t</Code> in the reader.
          </>
        }
      >
        <ThemeWall themes={themes} active={theme} onPick={pick} />
      </Section>
    </>
  );
}
