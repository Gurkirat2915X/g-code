import { useEffect, useState } from "react";
import { Globe, Trash2, Check, X, Sparkles, Download, Cpu, Plug } from "lucide-react";
import SpaceCanvas from "./SpaceCanvas";

export type GSpaceOpMode = "install" | "uninstall";

interface Props {
  moduleName: string;
  mode: GSpaceOpMode;
  error: string;
  done: boolean;
  onClose: () => void;
}

/** Full-screen deep-space orbital overlay for g-space Install & Uninstall actions. */
export default function GSpaceOverlay({
  moduleName,
  mode,
  error,
  done,
  onClose,
}: Props) {
  const isInstall = mode === "install";
  const steps = isInstall
    ? [
        { label: "Connecting to GitHub Releases", icon: Sparkles },
        { label: `Downloading ${moduleName}`, icon: Download },
        { label: "Installing to g-space/modules", icon: Cpu },
        { label: "Enabling MCP server in config.toml", icon: Plug },
      ]
    : [
        { label: `Removing g-space/modules/${moduleName}`, icon: Trash2 },
        { label: "Cleaning MCP entry from config.toml", icon: Plug },
      ];

  const [activeStep, setActiveStep] = useState(0);

  useEffect(() => {
    setActiveStep(0);
    if (done || error) return;
    const timer = window.setInterval(() => {
      setActiveStep((s) => Math.min(steps.length - 1, s + 1));
    }, 950);
    return () => window.clearInterval(timer);
  }, [done, error, mode, moduleName, steps.length]);

  const pct = error
    ? 34
    : done
      ? 100
      : Math.min(92, Math.round(((activeStep + 0.65) / steps.length) * 100));

  return (
    <div className="fixed inset-0 z-50 flex flex-col items-center justify-center bg-[#070914]/95 p-4 backdrop-blur-md">
      <SpaceCanvas />

      <div className="relative z-10 w-full max-w-[440px] overflow-hidden rounded-2xl border border-border-strong bg-chrome/90 p-7 shadow-[0_0_60px_rgba(125,207,255,0.08)] backdrop-blur-xl">
        {/* Top nebula hairline */}
        <div
          className={`absolute inset-x-0 top-0 h-[2px] ${
            error
              ? "bg-rose"
              : done
                ? "bg-teal"
                : "bg-gradient-to-r from-cyan via-violet to-rose"
          }`}
        />

        <div className="flex flex-col items-center text-center">
          {/* Dual counter-rotating orbital rings */}
          <div className="relative mb-5 flex h-24 w-24 items-center justify-center">
            {!done && !error && (
              <>
                <div
                  className={`absolute inset-0 animate-spin rounded-full border border-dashed ${
                    isInstall ? "border-cyan/45" : "border-rose/45"
                  }`}
                  style={{ animationDuration: "6s" }}
                >
                  <span
                    className={`absolute -top-1 left-1/2 h-2 w-2 -translate-x-1/2 rounded-full shadow-[0_0_10px_currentColor] ${
                      isInstall ? "bg-cyan text-cyan" : "bg-rose text-rose"
                    }`}
                  />
                </div>
                <div
                  className={`absolute inset-2.5 animate-spin rounded-full border ${
                    isInstall ? "border-violet/45" : "border-amber/45"
                  }`}
                  style={{ animationDuration: "3.5s", animationDirection: "reverse" }}
                >
                  <span
                    className={`absolute -bottom-1 left-1/2 h-1.5 w-1.5 -translate-x-1/2 rounded-full shadow-[0_0_8px_currentColor] ${
                      isInstall ? "bg-violet text-violet" : "bg-amber text-amber"
                    }`}
                  />
                </div>
              </>
            )}
            {done && (
              <span className="absolute inset-1 animate-ping rounded-full bg-teal/20" />
            )}
            <div
              className={`relative flex h-12 w-12 items-center justify-center rounded-2xl border shadow-lg ${
                error
                  ? "border-rose/50 bg-rose/15 text-rose"
                  : done
                    ? "border-teal/50 bg-teal/15 text-teal"
                    : isInstall
                      ? "border-cyan/50 bg-cyan/15 text-cyan"
                      : "border-rose/40 bg-rose/10 text-rose"
              }`}
            >
              {error ? (
                <X className="h-6 w-6" />
              ) : done ? (
                <Check className="h-6 w-6" />
              ) : isInstall ? (
                <Globe className="h-6 w-6" />
              ) : (
                <Trash2 className="h-6 w-6" />
              )}
            </div>
          </div>

          <h2 className="text-[17px] font-semibold tracking-[-0.015em] text-white">
            {error
              ? `${isInstall ? "Install" : "Uninstall"} failed`
              : done
                ? `${moduleName} ${isInstall ? "installed" : "removed"}`
                : `${isInstall ? "Installing" : "Removing"} ${moduleName}`}
          </h2>
          <p className="mt-1 font-mono-code text-[11.5px] text-text-muted">
            {error
              ? isInstall
                ? "Check network or GitHub release status"
                : "Close any running instance and try again"
              : done
                ? isInstall
                  ? "Ready to use across G-HUB & g-code TUI"
                  : "Removed from g-space cleanly"
                : `${pct}% · please wait`}
          </p>

          {/* Animated nebula progress bar */}
          <div className="mt-5 h-2 w-full overflow-hidden rounded-full bg-surface">
            <div
              className={`h-full rounded-full transition-all duration-500 ${
                error
                  ? "bg-rose"
                  : done
                    ? "bg-teal"
                    : "bg-gradient-to-r from-cyan via-violet to-rose"
              }`}
              style={{ width: `${pct}%` }}
            />
          </div>

          {/* Step checklist */}
          <div className="mt-5 flex w-full flex-col gap-2 text-left text-[12.5px]">
            {steps.map(({ label, icon: StepIcon }, idx) => {
              const completed = done || (!error && idx < activeStep);
              const current = !done && !error && idx === activeStep;
              return (
                <div
                  key={label}
                  className={`flex items-center gap-2.5 rounded-lg border px-3 py-2 transition-all duration-300 ${
                    completed
                      ? "border-teal/25 bg-teal/5 text-teal"
                      : current
                        ? "border-cyan/35 bg-cyan/10 text-cyan"
                        : "border-transparent bg-surface/40 text-text-muted"
                  }`}
                >
                  <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-chrome/80">
                    {completed ? (
                      <Check className="h-3 w-3" />
                    ) : (
                      <StepIcon className={`h-3 w-3 ${current ? "animate-pulse" : ""}`} />
                    )}
                  </span>
                  <span className={completed || current ? "font-medium" : ""}>{label}</span>
                </div>
              );
            })}
          </div>

          {error && (
            <p className="mt-4 w-full rounded-lg border border-rose/30 bg-rose/10 px-3 py-2 text-left text-[12px] text-rose">
              {error}
            </p>
          )}

          {(done || error) && (
            <button
              onClick={onClose}
              className="mt-5 h-9 rounded-xl bg-cyan px-6 text-[13px] font-semibold text-[#090b16] transition hover:bg-[#9ee0ff]"
            >
              Done
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
