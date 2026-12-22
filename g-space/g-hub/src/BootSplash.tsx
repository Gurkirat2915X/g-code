import { useEffect, useState } from "react";
import SpaceCanvas from "./SpaceCanvas";

export const GHUB_LOGO = [
  " ██████╗         ██╗  ██╗██╗   ██╗██████╗ ",
  "██╔════╝         ██║  ██║██║   ██║██╔══██╗",
  "██║  ███╗ █████╗ ███████║██║   ██║██████╔╝",
  "██║   ██║ ╚════╝ ██╔══██║██║   ██║██╔══██╗",
  "╚██████╔╝        ██║  ██║╚██████╔╝██████╔╝",
  " ╚═════╝         ╚═╝  ╚═╝ ╚═════╝ ╚═════╝ ",
].join("\n");

interface Props {
  onDone: () => void;
}

/** 3-second deep-space boot splash matching g-code TUI; click or press any key to skip. */
export default function BootSplash({ onDone }: Props) {
  const [fading, setFading] = useState(false);

  useEffect(() => {
    const fadeTimer = window.setTimeout(() => setFading(true), 2650);
    const doneTimer = window.setTimeout(() => onDone(), 3050);
    const onSkip = () => {
      setFading(true);
      window.setTimeout(onDone, 180);
    };
    window.addEventListener("keydown", onSkip, { once: true });
    return () => {
      window.clearTimeout(fadeTimer);
      window.clearTimeout(doneTimer);
      window.removeEventListener("keydown", onSkip);
    };
  }, [onDone]);

  return (
    <div
      onClick={() => {
        setFading(true);
        window.setTimeout(onDone, 180);
      }}
      className={`fixed inset-0 z-50 flex cursor-pointer flex-col items-center justify-center bg-[#090b16] transition-opacity duration-300 ${
        fading ? "opacity-0 pointer-events-none" : "opacity-100"
      }`}
    >
      <SpaceCanvas />
      <div className="relative z-10 flex flex-col items-center px-6 text-center">
        <pre
          aria-label="G-HUB"
          className="gcode-ascii-logo splash-reveal font-mono-code select-none whitespace-pre text-[11px] font-bold leading-[1.06] sm:text-[14.5px]"
        >
          {GHUB_LOGO}
        </pre>
        <p className="splash-subtitle mt-3 text-[13px] italic tracking-wide text-text-secondary">
          lightweight desktop hub for g-code
        </p>
        <span className="mt-1.5 font-mono-code text-[11px] text-text-muted">
          v0.4.6 · Chat · g-code · g-space
        </span>
      </div>
      <div className="relative z-10 mt-10 font-mono-code text-[11px] text-text-muted/80">
        press any key or click to skip
      </div>
    </div>
  );
}
