import { Footer } from '@/components/footer';
import { Formats } from '@/components/formats';
import { Header } from '@/components/header';
import { Hero } from '@/components/hero';
import { Install } from '@/components/install';
import { Paper } from '@/components/paper';
import { Reader } from '@/components/reader';
import { builtInThemes } from '@/lib/themes';

export default function Home() {
  return (
    <>
      <Header />
      <main>
        <Hero />
        <Formats />
        <Reader />
        <Paper themes={builtInThemes()} />
        <Install />
      </main>
      <Footer />
    </>
  );
}
