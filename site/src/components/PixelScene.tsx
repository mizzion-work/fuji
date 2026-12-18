import { useEffect, useRef } from "react";
import { paintScene, renderScene, type SceneOptions } from "./pixelScene";

// Level colours come from CSS (--px-1 … --px-sun in styles.css), so the scene
// follows light and dark mode. The canvas holds one pixel per cell and the
// browser scales it up without smoothing, which keeps the cells crisp.
const VARS = ["--px-1", "--px-2", "--px-3", "--px-snow", "--px-sun"];

export function PixelScene({
  cols,
  rows,
  seed = 0,
  options,
  className = "",
  position = "50% 100%",
}: {
  cols: number;
  rows: number;
  seed?: number;
  options?: SceneOptions;
  className?: string;
  /** CSS object-position: which part stays in view when the scene is cropped. */
  position?: string;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const key = JSON.stringify(options ?? {});

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const levels = renderScene(cols, rows, seed, options);
    const paint = () => {
      const style = getComputedStyle(canvas);
      const colors = VARS.map((v) => style.getPropertyValue(v).trim() || "transparent");
      paintScene(canvas, cols, rows, levels, colors);
    };
    paint();
    // Repaint when the theme toggle flips the .dark class.
    const observer = new MutationObserver(paint);
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () => observer.disconnect();
    // `key` stands for `options`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cols, rows, seed, key]);

  return (
    <canvas
      ref={ref}
      width={cols}
      height={rows}
      aria-hidden="true"
      className={`pixelated ${className}`}
      style={{ objectFit: "cover", objectPosition: position }}
    />
  );
}
