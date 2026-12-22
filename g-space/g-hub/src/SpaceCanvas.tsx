import { useEffect, useRef } from "react";

interface Star {
  x: number;
  y: number;
  r: number;
  alpha: number;
  phase: number;
  speed: number;
  color: string;
  sparkle: boolean;
}

interface Comet {
  x: number;
  y: number;
  vx: number;
  vy: number;
  life: number;
  maxLife: number;
  nextAt: number;
}

interface Nebula {
  x: number;
  y: number;
  r: number;
  rgb: string;
  alpha: number;
  driftX: number;
  driftY: number;
  phase: number;
}

/** Rich TUI-matched deep-space canvas: drifting nebula clouds, sparkle stars & shooting comets. */
export default function SpaceCanvas() {
  const ref = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    let raf = 0;
    let width = 0;
    let height = 0;
    let stars: Star[] = [];
    let nebulas: Nebula[] = [];
    let comet: Comet = {
      x: 0,
      y: 0,
      vx: -0.62,
      vy: 0.25,
      life: 0,
      maxLife: 820,
      nextAt: 900,
    };

    const starPalette = ["#c0caf5", "#7dcfff", "#bb9af7", "#f7768e", "#e0af68", "#9ece6a"];

    const init = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const rect = canvas.getBoundingClientRect();
      width = rect.width;
      height = rect.height;
      canvas.width = Math.max(1, Math.floor(width * dpr));
      canvas.height = Math.max(1, Math.floor(height * dpr));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      const count = Math.min(180, Math.max(85, Math.floor((width * height) / 7000)));
      stars = Array.from({ length: count }, (_, i) => {
        const sparkle = i % 16 === 0;
        return {
          x: Math.random() * width,
          y: Math.random() * height,
          r: sparkle ? 1.8 : 0.6 + Math.random() * 1.15,
          alpha: sparkle ? 0.55 + Math.random() * 0.4 : 0.2 + Math.random() * 0.55,
          phase: Math.random() * Math.PI * 2,
          speed: 0.4 + Math.random() * 1.25,
          color: starPalette[Math.floor(Math.random() * starPalette.length)],
          sparkle,
        };
      });

      nebulas = [
        { x: width * 0.18, y: height * 0.22, r: Math.max(width, height) * 0.36, rgb: "125,207,255", alpha: 0.075, driftX: 0.014, driftY: 0.008, phase: 0 },
        { x: width * 0.78, y: height * 0.18, r: Math.max(width, height) * 0.34, rgb: "187,154,247", alpha: 0.095, driftX: -0.011, driftY: 0.01, phase: 2.1 },
        { x: width * 0.52, y: height * 0.76, r: Math.max(width, height) * 0.38, rgb: "247,118,142", alpha: 0.055, driftX: 0.009, driftY: -0.007, phase: 4.2 },
        { x: width * 0.86, y: height * 0.74, r: Math.max(width, height) * 0.28, rgb: "115,218,202", alpha: 0.045, driftX: -0.01, driftY: -0.009, phase: 1.4 },
      ];
    };

    init();
    window.addEventListener("resize", init);

    let last = performance.now();
    const drawSparkle = (x: number, y: number, r: number, color: string, a: number) => {
      ctx.save();
      ctx.globalAlpha = a;
      ctx.fillStyle = color;
      ctx.beginPath();
      const s = r * 2.4;
      ctx.moveTo(x, y - s);
      ctx.quadraticCurveTo(x, y, x + s, y);
      ctx.quadraticCurveTo(x, y, x, y + s);
      ctx.quadraticCurveTo(x, y, x - s, y);
      ctx.quadraticCurveTo(x, y, x, y - s);
      ctx.fill();
      ctx.restore();
    };

    const draw = (now: number) => {
      const dt = Math.min(48, now - last);
      last = now;
      const t = now * 0.001;

      // Deep midnight-indigo vertical wash matching TUI backdrop
      const base = ctx.createLinearGradient(0, 0, 0, height);
      base.addColorStop(0, "#080a16");
      base.addColorStop(0.5, "#0d1022");
      base.addColorStop(1, "#090b17");
      ctx.fillStyle = base;
      ctx.fillRect(0, 0, width, height);

      // Slowly drifting layered nebula clouds
      for (const n of nebulas) {
        const nx = n.x + Math.sin(t * 0.18 + n.phase) * 28 + Math.cos(t * n.driftX * 10) * 18;
        const ny = n.y + Math.cos(t * 0.14 + n.phase) * 20 + Math.sin(t * n.driftY * 10) * 14;
        const grad = ctx.createRadialGradient(nx, ny, 0, nx, ny, n.r);
        grad.addColorStop(0, `rgba(${n.rgb}, ${n.alpha})`);
        grad.addColorStop(0.45, `rgba(${n.rgb}, ${n.alpha * 0.42})`);
        grad.addColorStop(1, `rgba(${n.rgb}, 0)`);
        ctx.fillStyle = grad;
        ctx.fillRect(0, 0, width, height);
      }

      // Twinkling stars & 4-point sparkles
      for (const s of stars) {
        const tw = 0.45 + 0.55 * Math.sin(t * s.speed + s.phase);
        const a = s.alpha * tw;
        if (s.sparkle) {
          drawSparkle(s.x, s.y, s.r, s.color, a);
        } else {
          ctx.globalAlpha = a;
          ctx.fillStyle = s.color;
          ctx.beginPath();
          ctx.arc(s.x, s.y, s.r, 0, Math.PI * 2);
          ctx.fill();
        }
      }
      ctx.globalAlpha = 1;

      // Diagonal shooting star with luminous head & tapering tail
      if (comet.life > 0) {
        comet.x += comet.vx * dt;
        comet.y += comet.vy * dt;
        comet.life -= dt;
        const fade = Math.min(1, comet.life / 240);
        const tx = comet.x - comet.vx * 135;
        const ty = comet.y - comet.vy * 135;
        const grad = ctx.createLinearGradient(comet.x, comet.y, tx, ty);
        grad.addColorStop(0, `rgba(255, 255, 255, ${0.95 * fade})`);
        grad.addColorStop(0.2, `rgba(125, 207, 255, ${0.75 * fade})`);
        grad.addColorStop(1, "rgba(187, 154, 247, 0)");
        ctx.strokeStyle = grad;
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(comet.x, comet.y);
        ctx.lineTo(tx, ty);
        ctx.stroke();

        ctx.fillStyle = `rgba(255, 255, 255, ${0.9 * fade})`;
        ctx.beginPath();
        ctx.arc(comet.x, comet.y, 1.8, 0, Math.PI * 2);
        ctx.fill();
      } else {
        comet.nextAt -= dt;
        if (comet.nextAt <= 0 && width > 200) {
          comet = {
            x: width * (0.5 + Math.random() * 0.45),
            y: height * (0.04 + Math.random() * 0.28),
            vx: -0.62 - Math.random() * 0.16,
            vy: 0.22 + Math.random() * 0.1,
            life: 820,
            maxLife: 820,
            nextAt: 3200 + Math.random() * 2800,
          };
        }
      }

      raf = requestAnimationFrame(draw);
    };

    const onVisibility = () => {
      if (document.hidden) {
        cancelAnimationFrame(raf);
      } else {
        last = performance.now();
        raf = requestAnimationFrame(draw);
      }
    };

    document.addEventListener("visibilitychange", onVisibility);
    raf = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(raf);
      document.removeEventListener("visibilitychange", onVisibility);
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
