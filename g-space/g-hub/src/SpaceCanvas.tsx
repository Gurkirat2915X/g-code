import { useEffect, useRef } from "react";

interface Star {
  x: number;
  y: number;
  r: number;
  speed: number;
  phase: number;
  color: string;
}

const PALETTE = ["#d9e6ff", "#7dcfff", "#bb9af7", "#e0af68", "#f7768e"];

/** Lightweight 60fps organic deep-space canvas echoing the g-code TUI backdrop. */
export default function SpaceCanvas() {
  const ref = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    let raf = 0;
    let width = 0;
    let height = 0;
    let stars: Star[] = [];
    let comet = { x: -1, y: -1, vx: 0, vy: 0, life: 0, nextAt: 1800 };

    const init = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      width = canvas.clientWidth;
      height = canvas.clientHeight;
      canvas.width = Math.max(1, Math.floor(width * dpr));
      canvas.height = Math.max(1, Math.floor(height * dpr));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      const count = Math.min(110, Math.max(48, Math.floor((width * height) / 11000)));
      stars = Array.from({ length: count }, (_, i) => ({
        x: Math.random() * width,
        y: Math.random() * height,
        r: Math.random() < 0.14 ? 1.5 : Math.random() < 0.45 ? 1.0 : 0.7,
        speed: 0.03 + Math.random() * 0.09,
        phase: i * 0.91,
        color: PALETTE[i % PALETTE.length],
      }));
    };

    init();
    window.addEventListener("resize", init);

    let last = performance.now();
    const draw = (now: number) => {
      const dt = Math.min(64, now - last);
      last = now;
      const t = now * 0.001;

      ctx.clearRect(0, 0, width, height);

      // Subtle layered nebula clouds matching g-code TUI
      const g1 = ctx.createRadialGradient(
        width * 0.22,
        height * 0.2,
        0,
        width * 0.22,
        height * 0.2,
        Math.max(width, height) * 0.45
      );
      g1.addColorStop(0, "rgba(187, 154, 247, 0.085)");
      g1.addColorStop(1, "rgba(187, 154, 247, 0)");
      ctx.fillStyle = g1;
      ctx.fillRect(0, 0, width, height);

      const g2 = ctx.createRadialGradient(
        width * 0.78,
        height * 0.72,
        0,
        width * 0.78,
        height * 0.72,
        Math.max(width, height) * 0.42
      );
      g2.addColorStop(0, "rgba(125, 207, 255, 0.07)");
      g2.addColorStop(1, "rgba(125, 207, 255, 0)");
      ctx.fillStyle = g2;
      ctx.fillRect(0, 0, width, height);

      // Twinkling organic stars
      for (const s of stars) {
        s.x -= s.speed * (dt * 0.06);
        if (s.x < -2) s.x = width + 2;
        const alpha = 0.28 + 0.55 * (0.5 + 0.5 * Math.sin(t * 1.4 + s.phase));
        ctx.globalAlpha = alpha;
        ctx.fillStyle = s.color;
        ctx.beginPath();
        ctx.arc(s.x, s.y, s.r, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.globalAlpha = 1;

      // Occasional diagonal shooting star
      if (comet.life > 0) {
        comet.x += comet.vx * dt;
        comet.y += comet.vy * dt;
        comet.life -= dt;
        const fade = Math.max(0, Math.min(1, comet.life / 450));
        const tx = comet.x - comet.vx * 180;
        const ty = comet.y - comet.vy * 180;
        const grad = ctx.createLinearGradient(comet.x, comet.y, tx, ty);
        grad.addColorStop(0, `rgba(235, 246, 255, ${0.9 * fade})`);
        grad.addColorStop(0.35, `rgba(125, 207, 255, ${0.45 * fade})`);
        grad.addColorStop(1, "rgba(125, 207, 255, 0)");
        ctx.strokeStyle = grad;
        ctx.lineWidth = 1.6;
        ctx.beginPath();
        ctx.moveTo(comet.x, comet.y);
        ctx.lineTo(tx, ty);
        ctx.stroke();
      } else {
        comet.nextAt -= dt;
        if (comet.nextAt <= 0 && width > 200) {
          comet = {
            x: width * (0.55 + Math.random() * 0.4),
            y: height * (0.04 + Math.random() * 0.24),
            vx: -0.58,
            vy: 0.24,
            life: 720,
            nextAt: 4200 + Math.random() * 3200,
          };
        }
      }

      raf = requestAnimationFrame(draw);
    };

    raf = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("resize", init);
    };
  }, []);

  return (
    <canvas
      ref={ref}
      aria-hidden="true"
      className="pointer-events-none absolute inset-0 h-full w-full"
    />
  );
}
