import { useEffect, useRef, useState } from "react";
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
  fit = false,
}: {
  cols: number;
  rows: number;
  seed?: number;
  options?: SceneOptions;
  className?: string;
  /** CSS object-position: which part stays in view when the scene is cropped. */
  position?: string;
  /**
   * Widen or narrow the scene to the box's shape instead of cropping it, so
   * the peak and the sun (near the right edge) stay in view at any size.
   */
  fit?: boolean;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const key = JSON.stringify(options ?? {});
  const [w, setW] = useState(cols);

  useEffect(() => {
    const canvas = ref.current;
    if (!fit || !canvas || !("ResizeObserver" in window)) return;
    const measure = () => {
      const { width, height } = canvas.getBoundingClientRect();
      if (!width || !height) return;
      const next = Math.round(Math.min(Math.max((rows * width) / height, rows * 1.1), rows * 3));
      setW((prev) => (Math.abs(prev - next) >= 3 ? next : prev));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(canvas);
    return () => observer.disconnect();
  }, [fit, rows]);

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const levels = renderScene(w, rows, seed, options);
    const paint = () => {
      const style = getComputedStyle(canvas);
      const colors = VARS.map((v) => style.getPropertyValue(v).trim() || "transparent");
      paintScene(canvas, w, rows, levels, colors);
    };
    paint();
    // Repaint when the theme toggle flips the .dark class.
    const observer = new MutationObserver(paint);
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () => observer.disconnect();
    // `key` stands for `options`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [w, rows, seed, key]);

  return (
    <canvas
      ref={ref}
      width={w}
      height={rows}
      aria-hidden="true"
      className={`pixelated ${className}`}
      style={{ objectFit: "cover", objectPosition: position }}
    />
  );
}
