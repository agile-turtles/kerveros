// SPDX-License-Identifier: GPL-3.0-or-later
import { useEffect, useState, useRef } from "react";
import { Button } from "@/components/ui/button";
import { X } from "lucide-react";
import { MOD_KEY } from "@/lib/platform";

const STORAGE_KEY = "kerveros.tour_completed";

interface Step {
  /** CSS selector — pick the first match in the DOM. */
  target: string;
  title: string;
  body: string;
  /** Where to place the tooltip relative to the target. */
  side: "bottom" | "left";
}

const STEPS: Step[] = [
  {
    target: "[data-tour='upload']",
    title: "Upload your first file",
    body: "Files are encrypted on your machine before leaving it. Drag-and-drop also works.",
    side: "bottom",
  },
  {
    target: "[data-tour='search']",
    title: "Search file names",
    body: `Press ${MOD_KEY}K to jump to the search box. In All Files it searches every folder; in a folder, only that folder.`,
    side: "bottom",
  },
  {
    target: "[data-tour='settings']",
    title: "Settings",
    body: `Press ${MOD_KEY}, to open settings. Workspace settings, crash reports and audit-log export all live here.`,
    side: "left",
  },
  {
    target: "[data-tour='about']",
    title: "Need help?",
    body: `Click the K logo any time to open About + version info. Press ${MOD_KEY}? to see all keyboard shortcuts.`,
    side: "bottom",
  },
];

interface Props {
  /** True when the file browser has finished loading and the user can be tour'd. */
  ready: boolean;
}

interface Position {
  top: number;
  left: number;
}

export function OnboardingTour({ ready }: Props) {
  const [active, set_active] = useState(false);
  const [step_index, set_step_index] = useState(0);
  const [position, set_position] = useState<Position | null>(null);
  const tooltip_ref = useRef<HTMLDivElement>(null);

  // Decide whether to start the tour. Only on first launch ever.
  useEffect(() => {
    if (!ready) return;
    if (localStorage.getItem(STORAGE_KEY) === "true") return;
    set_active(true);
  }, [ready]);

  // Position the tooltip next to the current step's target. Re-position on
  // window resize so the tour follows responsive reflows.
  useEffect(() => {
    if (!active) return;
    const compute = () => {
      const step = STEPS[step_index];
      const target = document.querySelector(step.target);
      if (!target) {
        // Target not in DOM — skip ahead
        if (step_index < STEPS.length - 1) {
          set_step_index((i) => i + 1);
        } else {
          finish();
        }
        return;
      }
      const rect = target.getBoundingClientRect();
      const tooltip_w = 280;
      const tooltip_h = 130;
      const margin = 12;
      let top = 0;
      let left = 0;
      if (step.side === "bottom") {
        top = rect.bottom + margin;
        left = rect.left + rect.width / 2 - tooltip_w / 2;
      } else {
        top = rect.top + rect.height / 2 - tooltip_h / 2;
        left = rect.left - tooltip_w - margin;
      }
      // Clamp to viewport
      left = Math.max(8, Math.min(left, window.innerWidth - tooltip_w - 8));
      top = Math.max(8, Math.min(top, window.innerHeight - tooltip_h - 8));
      set_position({ top, left });
    };
    compute();
    window.addEventListener("resize", compute);
    window.addEventListener("scroll", compute, true);
    return () => {
      window.removeEventListener("resize", compute);
      window.removeEventListener("scroll", compute, true);
    };
  }, [active, step_index]);

  const finish = () => {
    localStorage.setItem(STORAGE_KEY, "true");
    set_active(false);
  };

  if (!active || !position) return null;

  const step = STEPS[step_index];
  const is_last = step_index === STEPS.length - 1;

  return (
    <>
      {/* Dim backdrop */}
      <div
        className="fixed inset-0 z-40 pointer-events-none"
        style={{ background: "rgba(0,0,0,0.10)" }}
        aria-hidden
      />
      <div
        ref={tooltip_ref}
        className="fixed z-50 w-[280px] rounded-lg border bg-card p-4 shadow-xl"
        style={{ top: position.top, left: position.left }}
        role="dialog"
        aria-labelledby="tour-title"
      >
        <button
          onClick={finish}
          aria-label="Skip tour"
          className="absolute right-2 top-2 text-muted-foreground hover:text-foreground"
        >
          <X className="size-4" />
        </button>
        <h3 id="tour-title" className="font-semibold text-sm pr-6">
          {step.title}
        </h3>
        <p className="text-xs text-muted-foreground mt-1">{step.body}</p>
        <div className="flex items-center justify-between mt-3">
          <span className="text-xs text-muted-foreground">
            {step_index + 1} of {STEPS.length}
          </span>
          <div className="flex gap-1">
            <Button variant="ghost" size="sm" onClick={finish}>
              Skip
            </Button>
            <Button
              size="sm"
              onClick={() => {
                if (is_last) finish();
                else set_step_index(step_index + 1);
              }}
            >
              {is_last ? "Done" : "Next"}
            </Button>
          </div>
        </div>
      </div>
    </>
  );
}
