import { Globe, Trash2, Check, X } from "lucide-react";
import SpaceCanvas from "./SpaceCanvas";

export type GSpaceOpMode = "install" | "uninstall";

interface Props {
  moduleName: string;
  mode: GSpaceOpMode;
  error: string;
  done: boolean;
  onClose: () => void;
}

/** Full-screen deep-space overlay for g-space module Install & Uninstall actions. */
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
        "Connecting to GitHub Releases",
        `Downloading ${moduleName}`,
        "Installing to g-space/modules",
        "Enabling MCP server in config.toml",
      ]
    : [
        `Removing g-space/modules/${moduleName}`,
        "Cleaning MCP entry from config.toml",
      ];

  return (
    <div className="fixed inset-0 z-50 flex flex-col items-center justify-center bg-[#090b16]/95 backdrop-blur-sm">
      <SpaceCanvas />
      <div className="relative z-10 w-full max-w-md rounded-2xl border border-border bg-surface/90 p-6 backdrop-blur-md">
        <div className="flex flex-col items-center text-center">
          <div
            className={`relative mb-4 flex h-14 w-14 items-center justify-center rounded-2xl border ${
              error
                ? "border-rose/40 bg-rose/10 text-rose"
                : done
                ? "border-teal/40 bg-teal/10 text-teal"
                : isInstall
                ? "border-cyan/40 bg-cyan/10 text-cyan"
                : "border-violet/40 bg-violet/10 text-violet"
            }`}
          >
            {!done && !error && (
              <span
                className={`absolute inset-0 animate-ping rounded-2xl opacity-25 ${
                  isInstall ? "bg-cyan" : "bg-rose"
                }`}
              />
            )}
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

          <h2 className="text-[16px] font-semibold text-white">
            {error
              ? `${isInstall ? "Install" : "Uninstall"} failed`
              : done
              ? `${moduleName} ${isInstall ? "installed" : "removed"}`
              : `${isInstall ? "Installing" : "Removing"} ${moduleName}…`}
          </h2>

          {/* Sweeping nebula progress bar */}
          <div className="mt-4 h-1.5 w-full overflow-hidden rounded-full bg-chrome">
            <div
              className={`h-full rounded-full transition-all duration-300 ${
                error
                  ? "w-1/3 bg-rose"
                  : done
                  ? "w-full bg-teal"
                  : "gspace-indeterminate w-2/3"
              }`}
            />
          </div>

          {/* Step checklist */}
          <div className="mt-5 flex w-full flex-col gap-2 text-left text-[12.5px]">
            {steps.map((label, idx) => (
              <div
                key={label}
                className={`flex items-center gap-2 ${
                  done ? "text-teal" : error ? "text-text-muted" : idx === 0 ? "text-cyan" : "text-text-secondary"
                }`}
              >
                <span className="inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full border border-current text-[10px]">
                  {done ? "✓" : idx + 1}
                </span>
                <span>{label}</span>
              </div>
            ))}
          </div>

          {error && (
            <p className="mt-4 w-full rounded-lg border border-rose/30 bg-rose/10 px-3 py-2 text-left text-[12px] text-rose">
              {error}
            </p>
          )}

          {(done || error) && (
            <button
              onClick={onClose}
              className="mt-5 rounded-lg bg-cyan px-4 py-1.5 text-[12.5px] font-semibold text-[#090b16] transition hover:bg-[#9ee0ff]"
            >
              Done
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
