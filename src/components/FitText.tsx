import { useLayoutEffect, useRef } from "react";

/**
 * Text that picks the largest font size (between `min` and `max` px) at
 * which it fits in `lines` lines of its container. Below `min` it is cut
 * off after `lines + 1` lines with an ellipsis; the full text is the tooltip.
 */
export function FitText({
  text,
  min,
  max,
  lines = 2,
  as: Tag = "h1",
  className,
}: {
  text: string;
  min: number;
  max: number;
  lines?: number;
  as?: "h1" | "h2" | "p";
  className?: string;
}) {
  const ref = useRef<HTMLHeadingElement>(null);

  useLayoutEffect(() => {
    const el = ref.current;
    const box = el?.parentElement;
    if (!el || !box) return;
    let width = -1;
    const fits = (px: number) => {
      el.style.fontSize = `${px}px`;
      const lh = parseFloat(getComputedStyle(el).lineHeight) || px;
      return el.scrollHeight <= lh * lines + 2 && el.scrollWidth <= el.clientWidth + 1;
    };
    const fit = () => {
      // Lift the clamp while measuring so scrollHeight is the real height.
      el.style.webkitLineClamp = "unset";
      let lo = min,
        hi = max,
        best = min;
      while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (fits(mid)) {
          best = mid;
          lo = mid + 1;
        } else hi = mid - 1;
      }
      el.style.fontSize = `${best}px`;
      el.style.webkitLineClamp = String(lines + 1);
    };
    fit();
    // Refit when the container's width changes, and once the display font has loaded.
    const ro = new ResizeObserver(([e]) => {
      if (Math.abs(e.contentRect.width - width) < 1) return;
      width = e.contentRect.width;
      fit();
    });
    ro.observe(box);
    document.fonts?.ready.then(fit);
    return () => ro.disconnect();
  }, [text, min, max, lines]);

  return (
    <Tag ref={ref} className={`fit-text${className ? ` ${className}` : ""}`} title={text}>
      {text}
    </Tag>
  );
}
