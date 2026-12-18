import { PixelScene } from "../components/PixelScene";
import { Nav } from "../components/ui";

export function NotFound() {
  return (
    <>
      <Nav />
      <main className="sky relative h-screen min-h-[560px] overflow-hidden">
        <PixelScene
          cols={300}
          rows={170}
          seed={404}
          options={{ peak: 0.5, sky: 0.45, fadeEdges: false, treesLeft: 0.5, treesRight: 0.5 }}
          className="hero-scene"
        />
        <div className="hero-wash-center pointer-events-none absolute inset-0" />
        <div className="relative mx-auto max-w-xl px-6 pt-40 text-center">
          <p className="font-mono text-xs uppercase tracking-[0.3em] text-muted">404 · off the trail</p>
          <h1 className="mt-4 font-display text-4xl font-semibold tracking-tight sm:text-5xl">Lost in the clouds.</h1>
          <p className="mt-4 text-muted">This page isn't on the mountain.</p>
          <a href="/" className="mt-8 inline-flex rounded-full bg-navy px-6 py-3 font-medium text-white dark:bg-snow dark:text-navy-deep">
            Back to base camp
          </a>
        </div>
      </main>
    </>
  );
}
